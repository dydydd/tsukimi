//! A virtualised list of uniform-height rows that builds only what it paints.
//!
//! `gpui::uniform_list` finds the row height by rendering the first item, and it
//! does that twice every frame: once in `request_layout` and once in `prepaint`.
//! For a poster grid such a measurement builds a whole row — a dozen cards with
//! artwork, captions and click handlers — that is thrown away. The row height is
//! already known (it comes from the card size), so the measurement is pure cost:
//! it is why scrolling a 24-card-per-row library spends a frame's budget on two
//! rows nobody sees.
//!
//! This element declares the height instead of measuring it. `request_layout`
//! reports `row_height * row_count` and builds nothing at all; the row builder
//! runs once per frame, in `prepaint`, for the visible range only. Everything
//! else is GPUI's own: `Interactivity` owns the wheel handling, the hitbox, the
//! content mask, offset clamping and deferred scrolling, exactly as it does for
//! `uniform_list`, so hit testing, hover, focus, image preload and the scroll
//! handle behave the same.
//!
//! The visible-range arithmetic is copied from `uniform_list` deliberately. If it
//! differed by a pixel, a list swapped over to this element would build a
//! different set of rows than the one it replaced, and the difference would show
//! up as a blank strip at one edge.

use std::{
    cmp,
    ops::Range,
};

use gpui::{
    AnyElement,
    App,
    AvailableSpace,
    Bounds,
    DeferredScrollToItem,
    Element,
    ElementId,
    GlobalElementId,
    Hitbox,
    InspectorElementId,
    InteractiveElement,
    Interactivity,
    IntoElement,
    ItemSize,
    LayoutId,
    Overflow,
    Pixels,
    ScrollHandle,
    ScrollStrategy,
    StatefulInteractiveElement,
    StyleRefinement,
    Styled,
    UniformListScrollHandle,
    Window,
    point,
    size,
};

/// Rows of a fixed height, built on demand.
pub(crate) fn virtual_rows<R>(
    id: impl Into<ElementId>, row_count: usize, row_height: Pixels,
    render_rows: impl 'static + Fn(Range<usize>, &mut Window, &mut App) -> Vec<R>,
) -> VirtualRows
where
    R: IntoElement,
{
    // `uniform_list`'s base style: the element scrolls vertically and masks its
    // overflow, which is what clips rows that are half outside the viewport.
    let mut base_style = StyleRefinement::default();
    base_style.overflow.y = Some(Overflow::Scroll);

    let mut interactivity = Interactivity::new();
    interactivity.element_id = Some(id.into());
    interactivity.base_style = Box::new(base_style);

    VirtualRows {
        row_count,
        row_height,
        render_rows: Box::new(move |range, window, cx| {
            render_rows(range, window, cx)
                .into_iter()
                .map(IntoElement::into_any_element)
                .collect()
        }),
        interactivity,
        scroll_handle: None,
        base_handle: None,
    }
}

/// The row builder a caller hands over: one call per frame, visible rows only.
type RowBuilder = Box<dyn Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement>>;

/// The element returned by [`virtual_rows`].
pub(crate) struct VirtualRows {
    row_count: usize,
    row_height: Pixels,
    render_rows: RowBuilder,
    interactivity: Interactivity,
    /// The caller's scroll handle, so `is_scrollable`, `is_scrolled_to_end` and
    /// `scroll_to_item` keep their meaning.
    scroll_handle: Option<UniformListScrollHandle>,
    /// The same scroll state `interactivity` tracks, for deferred scrolls.
    base_handle: Option<ScrollHandle>,
}

/// What one frame's `prepaint` produced: the rows that were built.
pub(crate) struct RowsFrameState {
    rows: Vec<AnyElement>,
}

impl VirtualRows {
    /// Follows `uniform_list`'s `track_scroll`: the caller's handle records the
    /// offset, the item size and any pending scroll-to-item.
    ///
    /// Unlike `uniform_list` the handle's `y_flipped` flag is ignored: it can
    /// only be set from `uniform_list`'s own builder, so no handle that reaches
    /// this element can have it set.
    pub(crate) fn track_scroll(mut self, handle: &UniformListScrollHandle) -> Self {
        let base = handle.0.borrow().base_handle.clone();
        self = <Self as StatefulInteractiveElement>::track_scroll(self, &base);
        self.scroll_handle = Some(handle.clone());
        self.base_handle = Some(base);
        self
    }
}

impl Styled for VirtualRows {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for VirtualRows {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl StatefulInteractiveElement for VirtualRows {}

impl Element for VirtualRows {
    type RequestLayoutState = RowsFrameState;
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        self.interactivity.element_id.clone()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self, global_id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>,
        window: &mut Window, cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let row_count = self.row_count;
        let row_height = self.row_height;

        // No item is rendered here: the whole content height is arithmetic.
        let layout_id = self.interactivity.request_layout(
            global_id,
            inspector_id,
            window,
            cx,
            |style, window, _cx| {
                window.with_text_style(style.text_style().cloned(), |window| {
                    window.request_keyed_measured_layout(
                        style,
                        (row_height, row_count),
                        move |known_dimensions, available_space, _window, _cx| {
                            let desired_height = row_height * row_count as f32;
                            let width =
                                known_dimensions
                                    .width
                                    .unwrap_or(match available_space.width {
                                        AvailableSpace::Definite(width) => width,
                                        // There is no measured row to take an intrinsic
                                        // width from; every caller fills a definite
                                        // container, which is what `w_full` gives it.
                                        AvailableSpace::MinContent | AvailableSpace::MaxContent => {
                                            Pixels::ZERO
                                        }
                                    });
                            let height = match available_space.height {
                                AvailableSpace::Definite(height) => desired_height.min(height),
                                AvailableSpace::MinContent | AvailableSpace::MaxContent => {
                                    desired_height
                                }
                            };
                            size(width, height)
                        },
                    )
                })
            },
        );

        (layout_id, RowsFrameState { rows: Vec::new() })
    }

    fn prepaint(
        &mut self, global_id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>, frame_state: &mut Self::RequestLayoutState, window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        let style = self
            .interactivity
            .compute_style(global_id, None, window, cx);
        let border = style.border_widths.to_pixels(window.rem_size());
        let padding = style
            .padding
            .to_pixels(bounds.size.into(), window.rem_size());
        let padded_bounds = Bounds::from_corners(
            bounds.origin + point(border.left + padding.left, border.top + padding.top),
            bounds.bottom_right()
                - point(border.right + padding.right, border.bottom + padding.bottom),
        );

        let row_count = self.row_count;
        let row_height = self.row_height;
        let content_size = size(padded_bounds.size.width, row_height * row_count as f32);

        // Bookkeeping `uniform_list` does before rendering: the caller's handle
        // learns how tall the content is, and a pending `scroll_to_item` is
        // claimed so it applies to this frame.
        let scroll_to_item = self.scroll_handle.as_ref().and_then(|handle| {
            let mut state = handle.0.borrow_mut();
            state.last_item_size = Some(ItemSize {
                item: padded_bounds.size,
                contents: content_size,
            });
            state.deferred_scroll_to_item.take()
        });
        let base_handle = self.base_handle.clone();
        let render_rows = &self.render_rows;

        self.interactivity.prepaint(
            global_id,
            inspector_id,
            bounds,
            content_size,
            window,
            cx,
            |_style, mut scroll_offset, hitbox, window, cx| {
                if row_count == 0 {
                    return hitbox;
                }

                if let Some(DeferredScrollToItem {
                    item_index,
                    strategy,
                    offset,
                    scroll_strict,
                }) = scroll_to_item
                {
                    let list_height = padded_bounds.size.height;
                    let item_index = item_index.min(row_count.saturating_sub(1));
                    let item_top = row_height * item_index as f32;
                    let item_bottom = item_top + row_height;
                    let scrolled = -scroll_offset.y;
                    let offset_pixels = row_height * offset as f32;

                    let is_above = item_top < scrolled + offset_pixels;
                    let is_below = item_bottom > scrolled + list_height;
                    if scroll_strict || is_above || is_below {
                        let strategy = match strategy {
                            ScrollStrategy::Nearest if is_above => ScrollStrategy::Top,
                            ScrollStrategy::Nearest if is_below => ScrollStrategy::Bottom,
                            strategy => strategy,
                        };
                        let max_scroll_offset =
                            (content_size.height - list_height).max(Pixels::ZERO);
                        let new_y =
                            match strategy {
                                ScrollStrategy::Top => -(item_top - offset_pixels)
                                    .clamp(Pixels::ZERO, max_scroll_offset),
                                ScrollStrategy::Center => {
                                    let item_center = item_top + row_height / 2.0;
                                    let viewport_height = list_height - offset_pixels;
                                    let viewport_center = offset_pixels + viewport_height / 2.0;
                                    let target = item_center - viewport_center;
                                    -target.clamp(Pixels::ZERO, max_scroll_offset)
                                }
                                ScrollStrategy::Bottom => -(item_bottom - list_height)
                                    .clamp(Pixels::ZERO, max_scroll_offset),
                                ScrollStrategy::Nearest => scroll_offset.y,
                            };
                        scroll_offset.y = new_y;
                        if let Some(base) = &base_handle {
                            base.set_offset(point(scroll_offset.x, new_y));
                        }
                    }
                }

                let scroll_top = -scroll_offset.y.to_f64();
                let visible = visible_rows(
                    scroll_top - padding.top.to_f64(),
                    padded_bounds.size.height.to_f64(),
                    row_height.to_f64(),
                    row_count,
                );
                let available_space = size(
                    AvailableSpace::Definite(padded_bounds.size.width),
                    AvailableSpace::Definite(row_height),
                );

                // The only place a row is built. Everything outside `visible`
                // does not exist this frame, which is the entire point of the
                // element: nothing is built to be measured.
                let rows = render_rows(visible.clone(), window, cx);
                for (mut row, index) in rows.into_iter().zip(visible) {
                    let row_top = row_height.to_f64() * index as f64 - scroll_top;
                    let origin =
                        padded_bounds.origin + point(scroll_offset.x, Pixels::from(row_top));
                    row.layout_as_root(available_space, window, cx);
                    row.prepaint_at(origin, window, cx);
                    frame_state.rows.push(row);
                }

                hitbox
            },
        )
    }

    fn paint(
        &mut self, global_id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>, frame_state: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState, window: &mut Window, cx: &mut App,
    ) {
        self.interactivity.paint(
            global_id,
            inspector_id,
            bounds,
            hitbox.as_ref(),
            window,
            cx,
            |_style, window, cx| {
                for row in &mut frame_state.rows {
                    row.paint(window, cx);
                }
            },
        );
    }
}

/// The rows `scroll_top .. scroll_top + viewport_height` covers.
///
/// This is `uniform_list`'s arithmetic — f64, `floor` for the first row and
/// `ceil` for the last — so swapping a list to this element cannot change which
/// rows exist in a frame.
fn visible_rows(
    scroll_top: f64, viewport_height: f64, row_height: f64, row_count: usize,
) -> Range<usize> {
    if row_count == 0 || row_height.is_nan() || row_height <= 0.0 || !viewport_height.is_finite() {
        return 0..0;
    }
    let first = (scroll_top / row_height).floor().max(0.0) as usize;
    let end = ((scroll_top + viewport_height) / row_height)
        .ceil()
        .max(0.0) as usize;
    cmp::min(first, row_count)..cmp::min(end, row_count)
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        rc::Rc,
    };

    use gpui::{
        Context,
        ParentElement as _,
        Render,
        SharedString,
        TestAppContext,
        VisualTestContext,
        div,
        px,
    };

    use super::*;

    #[test]
    fn the_visible_range_covers_exactly_the_painted_rows() {
        // A 300 px viewport of 100 px rows: three rows, no more.
        assert_eq!(visible_rows(0.0, 300.0, 100.0, 10), 0..3);
        // Part of a row scrolled away pulls the next one in; nothing above it is
        // built until that row is gone.
        assert_eq!(visible_rows(50.0, 300.0, 100.0, 10), 0..4);
        assert_eq!(visible_rows(100.0, 300.0, 100.0, 10), 1..4);
        assert_eq!(visible_rows(400.0, 300.0, 100.0, 10), 4..7);
        // The end of the list clamps to the last row, and an offset past the end
        // asks for no rows rather than inventing them.
        assert_eq!(visible_rows(750.0, 300.0, 100.0, 10), 7..10);
        assert_eq!(visible_rows(900.0, 300.0, 100.0, 10), 9..10);
        assert_eq!(visible_rows(1000.0, 300.0, 100.0, 10), 10..10);
        // A list shorter than the viewport is all of its rows.
        assert_eq!(visible_rows(0.0, 300.0, 100.0, 2), 0..2);
        assert_eq!(visible_rows(0.0, 300.0, 100.0, 0), 0..0);
        // Degenerate geometry never yields a range.
        assert_eq!(visible_rows(0.0, 300.0, 0.0, 10), 0..0);
        assert_eq!(visible_rows(0.0, f64::NAN, 100.0, 10), 0..0);
    }

    struct Host {
        row_count: usize,
        built: Rc<RefCell<Vec<Range<usize>>>>,
        scroll: UniformListScrollHandle,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let built = self.built.clone();
            div().w(px(400.0)).h(px(300.0)).child(
                virtual_rows(
                    "test-rows",
                    self.row_count,
                    px(100.0),
                    move |range, _window, _cx| {
                        built.borrow_mut().push(range.clone());
                        range
                            .map(|index| {
                                div()
                                    .w_full()
                                    .h(px(100.0))
                                    .child(SharedString::from(format!("row {index}")))
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.scroll)
                .w_full()
                .h_full(),
            )
        }
    }

    /// Every frame of the test window, with what the row builder was asked for.
    fn frames(
        visual: &mut VisualTestContext, host: &gpui::Entity<Host>,
        built: &RefCell<Vec<Range<usize>>>,
    ) -> Vec<Range<usize>> {
        built.borrow_mut().clear();
        host.update(&mut *visual, |_, cx| cx.notify());
        visual.run_until_parked();
        built.borrow().clone()
    }

    #[gpui::test]
    fn a_frame_builds_the_visible_rows_and_nothing_else(cx: &mut TestAppContext) {
        let built = Rc::new(RefCell::new(Vec::new()));
        let scroll = UniformListScrollHandle::new();
        let (host, visual) = cx.add_window_view(|_, _| Host {
            row_count: 1_000,
            built: built.clone(),
            scroll: scroll.clone(),
        });

        // 1000 rows of 100 px in a 300 px viewport: the content is declared at
        // its full height without a single row being built to measure it.
        let mut drawn = frames(visual, &host, &built);
        assert!(!drawn.is_empty(), "the view must draw");
        for range in &drawn {
            assert_eq!(
                *range,
                0..3,
                "a frame may only build the rows it paints; {range:?} would be a \
                 measurement pass or a full-table build"
            );
        }

        let measured = scroll
            .0
            .borrow()
            .last_item_size
            .expect("prepaint reports the content size");
        assert_eq!(measured.item.height, px(300.0));
        assert_eq!(measured.contents.height, px(100_000.0));
        assert!(scroll.is_scrollable(), "a thousand rows must still scroll");

        // Scrolling by two and a half rows moves the window of built rows with
        // the viewport, and the rows above it stop being built at all.
        scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.0), px(-250.0)));
        drawn = frames(visual, &host, &built);
        assert!(!drawn.is_empty(), "the scrolled view must draw");
        for range in &drawn {
            assert_eq!(*range, 2..6, "the visible rows follow the scroll offset");
        }

        // A short list declares no scrollable overflow, so no wheel handler
        // swallows the gesture for a page that cannot move.
        let short = Rc::new(RefCell::new(Vec::new()));
        let short_scroll = UniformListScrollHandle::new();
        let (short_host, visual) = cx.add_window_view(|_, _| Host {
            row_count: 2,
            built: short.clone(),
            scroll: short_scroll.clone(),
        });
        let drawn = frames(visual, &short_host, &short);
        assert_eq!(drawn, vec![0..2]);
        assert!(!short_scroll.is_scrollable());
    }
}
