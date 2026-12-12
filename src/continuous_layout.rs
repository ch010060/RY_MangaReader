// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::ops::Range;

const ESTIMATED_ASPECT: f32 = 1.4;
const MAX_ASPECT: f32 = 64.0;
const PAGE_GAP: f64 = 8.0;

#[derive(Default)]
pub(crate) struct ContinuousLayout {
    aspects: Vec<f32>,
    bounds: Vec<Range<f32>>,
    width: f32,
    dirty: bool,
}

impl ContinuousLayout {
    pub(crate) fn reset(&mut self, page_count: usize) {
        self.aspects.clear();
        self.aspects.resize(page_count, ESTIMATED_ASPECT);
        self.bounds.clear();
        self.dirty = true;
    }

    pub(crate) fn len(&self) -> usize {
        self.aspects.len()
    }

    pub(crate) fn set_aspect(&mut self, page: usize, height_over_width: f32) -> bool {
        if !height_over_width.is_finite() || height_over_width <= 0.0 {
            return false;
        }
        let Some(aspect) = self.aspects.get_mut(page) else {
            return false;
        };
        let measured = height_over_width.min(MAX_ASPECT);
        if *aspect == measured {
            return false;
        }
        *aspect = measured;
        self.dirty = true;
        true
    }

    pub(crate) fn reflow(&mut self, width: f32) -> bool {
        let width = if width.is_finite() {
            width.clamp(1.0, 16_384.0)
        } else {
            1.0
        };
        if !self.dirty && width == self.width {
            return false;
        }
        self.width = width;
        self.dirty = false;
        self.bounds.clear();

        // Accumulate in f64 to avoid rounding errors building up over long documents.
        let mut y = 0.0;
        for &aspect in &self.aspects {
            let end = y + (f64::from(width) * f64::from(aspect)).max(1.0);
            self.bounds.push(y as f32..end as f32);
            y = end + PAGE_GAP;
        }
        true
    }

    pub(crate) fn height(&self) -> f32 {
        self.bounds.last().map_or(0.0, |bounds| bounds.end)
    }

    pub(crate) fn page_bounds(&self, index: usize) -> Range<f32> {
        self.bounds.get(index).cloned().unwrap_or(0.0..0.0)
    }

    /// Visible slice of this page, excluding gaps and neighboring pages.
    pub(crate) fn visible_fraction(&self, page: usize, viewport: Range<f32>) -> Option<Range<f32>> {
        let bounds = self.page_bounds(page);
        let height = bounds.end - bounds.start;
        let start = viewport.start.max(bounds.start);
        let end = viewport.end.min(bounds.end);
        (start < end).then(|| (start - bounds.start) / height..(end - bounds.start) / height)
    }

    /// Center a thumbnail click without scrolling past either edge of the selected page.
    pub(crate) fn centered_offset(&self, page: usize, fraction: f32, viewport: f32) -> f32 {
        let bounds = self.page_bounds(page);
        let last_top = (bounds.end - viewport).max(bounds.start);
        (self.offset_at(page, fraction) - viewport * 0.5).clamp(bounds.start, last_top)
    }

    pub(crate) fn visible(&self, top: f32, bottom: f32) -> Range<usize> {
        if top.is_nan() || bottom.is_nan() || top >= bottom {
            return 0..0;
        }
        let first = self.bounds.partition_point(|bounds| bounds.end <= top);
        let end = self.bounds.partition_point(|bounds| bounds.start < bottom);
        first..end
    }

    /// A position in a gap still belongs to the preceding page.
    pub(crate) fn page_at(&self, y: f32) -> usize {
        self.bounds
            .partition_point(|bounds| bounds.start <= y)
            .saturating_sub(1)
    }

    pub(crate) fn offset_at(&self, page: usize, fraction: f32) -> f32 {
        let bounds = self.page_bounds(page.min(self.bounds.len().saturating_sub(1)));
        bounds.start + (bounds.end - bounds.start) * page_fraction(fraction)
    }

    pub(crate) fn position_at(&self, y: f32) -> (usize, f32) {
        let page = self.page_at(y);
        let bounds = self.page_bounds(page);
        let height = bounds.end - bounds.start;
        let fraction = if height <= 0.0 {
            0.0
        } else {
            page_fraction((y - bounds.start) / height)
        };
        (page, fraction)
    }
}

fn page_fraction(fraction: f32) -> f32 {
    if fraction.is_nan() {
        0.0
    } else {
        fraction.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::ContinuousLayout;

    #[test]
    fn thumbnail_slice_and_click_respect_page_boundaries() {
        let mut layout = ContinuousLayout::default();
        layout.reset(2);
        layout.set_aspect(0, 1.0);
        layout.set_aspect(1, 4.0);
        layout.reflow(100.0);
        assert_eq!(layout.visible_fraction(0, 50.0..208.0), Some(0.5..1.0));
        assert_eq!(layout.visible_fraction(1, 50.0..208.0), Some(0.0..0.25));
        assert_eq!(layout.visible_fraction(1, 100.0..108.0), None);
        assert_eq!(layout.centered_offset(0, 0.9, 200.0), 0.0);
        assert_eq!(layout.centered_offset(1, 0.0, 100.0), 108.0);
        assert_eq!(layout.centered_offset(1, 1.0, 100.0), 408.0);
        let top = layout.centered_offset(1, 0.625, 100.0);
        assert_eq!(
            layout.visible_fraction(1, top..top + 100.0),
            Some(0.5..0.75)
        );
    }

    #[test]
    fn mixed_aspects_and_gaps_match_visible_pages() {
        let mut layout = ContinuousLayout::default();
        layout.reset(3);
        assert!(layout.set_aspect(0, 1.0));
        assert!(layout.set_aspect(1, 0.5));
        assert!(layout.set_aspect(2, 2.0));
        assert!(layout.reflow(100.0));
        assert!(!layout.reflow(100.0));

        assert_eq!(layout.len(), 3);
        assert_eq!(layout.page_bounds(0), 0.0..100.0);
        assert_eq!(layout.page_bounds(1), 108.0..158.0);
        assert_eq!(layout.page_bounds(2), 166.0..366.0);
        assert_eq!(layout.height(), 366.0);
        assert_eq!(layout.visible(100.0, 108.0), 1..1);
        assert_eq!(layout.visible(100.0, 166.0), 1..2);
        assert_eq!(layout.visible(90.0, 170.0), 0..3);
        assert_eq!(layout.page_at(104.0), 0);
        assert_eq!(layout.page_at(108.0), 1);
        assert_eq!(layout.position_at(104.0), (0, 1.0));
    }

    #[test]
    fn late_dimensions_and_resize_preserve_a_page_relative_anchor() {
        let mut layout = ContinuousLayout::default();
        layout.reset(4);
        layout.reflow(200.0);
        let spot = layout.position_at(layout.offset_at(2, 0.5));
        assert_eq!(spot, (2, 0.5));
        let old_offset = layout.offset_at(spot.0, spot.1);

        assert!(layout.set_aspect(1, 3.0));
        assert!(!layout.set_aspect(1, 3.0));
        assert!(layout.reflow(200.0));
        let new_offset = layout.offset_at(spot.0, spot.1);
        assert!(new_offset > old_offset);
        assert_eq!(layout.position_at(new_offset), spot);

        assert!(layout.reflow(400.0));
        assert!(layout.offset_at(spot.0, spot.1) > new_offset);
        assert_eq!(layout.position_at(layout.offset_at(spot.0, spot.1)), spot);
    }

    #[test]
    fn far_seek_looks_up_the_requested_page_at_its_exact_start() {
        let mut layout = ContinuousLayout::default();
        layout.reset(20_000);
        layout.reflow(873.4375);

        let target = layout.offset_at(14_321, 0.0);
        assert_eq!(layout.page_at(target), 14_321);
        assert_eq!(layout.position_at(target), (14_321, 0.0));
        assert_eq!(layout.visible(target, target + 600.0), 14_321..14_322);
        assert_eq!(layout.page_at(layout.height()), 19_999);
    }

    #[test]
    fn empty_and_narrow_layouts_have_bounded_geometry() {
        let mut layout = ContinuousLayout::default();
        assert_eq!(layout.visible(0.0, 10.0), 0..0);
        assert_eq!(layout.position_at(10.0), (0, 0.0));
        assert_eq!(layout.offset_at(0, 0.5), 0.0);

        layout.reset(2);
        assert!(!layout.set_aspect(0, f32::NAN));
        assert!(!layout.set_aspect(2, 1.0));
        assert!(layout.set_aspect(1, 5_000.0));
        assert!(layout.reflow(0.0));
        assert_eq!(
            layout.page_bounds(1).end - layout.page_bounds(1).start,
            64.0
        );
        assert!(layout.height().is_finite());
        assert_eq!(layout.offset_at(usize::MAX, 2.0), layout.height());
        assert_eq!(
            layout.visible(layout.height(), layout.height() + 10.0),
            2..2
        );
        assert_eq!(layout.visible(10.0, 10.0), 0..0);

        layout.reset(0);
        assert_eq!(layout.height(), 0.0);
        assert_eq!(layout.page_bounds(0), 0.0..0.0);
    }
}
