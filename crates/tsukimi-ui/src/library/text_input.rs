//! A single-line text field.
//!
//! GPUI has no input element; `examples/input.rs` is the reference implementation
//! of the trait pair (`EntityInputHandler` plus an `Element`) and this is the
//! reduced, single-line version of it. Everything the login form and the search
//! box need is here: caret, selection, IME composition, paste and cut.

use std::ops::Range;

use gpui::{
    App,
    Bounds,
    ClipboardItem,
    Context,
    CursorStyle,
    Element,
    ElementId,
    ElementInputHandler,
    EntityInputHandler,
    FocusHandle,
    Focusable,
    GlobalElementId,
    IntoElement,
    LayoutId,
    MouseButton,
    MouseDownEvent,
    MouseMoveEvent,
    MouseUpEvent,
    PaintQuad,
    Pixels,
    Point,
    SharedString,
    Style,
    Styled,
    TextRun,
    UTF16Selection,
    UnderlineStyle,
    Window,
    actions,
    div,
    fill,
    point,
    prelude::*,
    px,
    relative,
    size,
};

use crate::theme::Theme;

actions!(
    library_text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Submit,
        FocusNext,
        FocusPrevious,
        Cancel,
    ]
);

/// Emitted when the user presses return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submitted(pub String);

/// Emitted on every content change, so a debounce can hang off it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed(pub String);

/// Emitted when escape is pressed while this field owns focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// A one-line text field.
pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<gpui::ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    theme: Theme,
    /// Whether the field draws its own box (fill, border, padding).
    ///
    /// The server form puts its fields inside 48 px list rows, where a second
    /// border would double the hairline the row already draws; `false` makes the
    /// field a bare editing surface that fills the row instead.
    chrome: bool,
    /// The field's height in pixels. 32 is the standalone field; the row form
    /// asks for the row's usable interior.
    height: f32,
    /// Whether the text is drawn as a bullet mask (a password field).
    secret: bool,
    _theme_watch: Option<gpui::Subscription>,
}

impl TextInput {
    pub fn new(theme: Theme, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let theme_watch = Theme::observe(cx, |view, theme| view.theme = *theme);
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            theme,
            chrome: true,
            height: FIELD_HEIGHT,
            secret: false,
            _theme_watch: Some(theme_watch),
        }
    }

    /// A field with no box of its own, for use inside a row that draws one.
    pub fn without_chrome(mut self) -> Self {
        self.chrome = false;
        self
    }

    /// Sizes the editing surface, so a field can fill a taller row.
    pub fn with_height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// Masks the text as bullets, for a password field.
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    pub fn set_secret(&mut self, secret: bool, cx: &mut Context<Self>) {
        if self.secret == secret {
            return;
        }
        self.secret = secret;
        cx.notify();
    }

    pub fn is_secret(&self) -> bool {
        self.secret
    }

    /// The current text.
    pub fn text(&self) -> String {
        self.content.to_string()
    }

    /// The string that is actually shaped and painted.
    ///
    /// A masked field substitutes every character with a bullet of the *same
    /// UTF-8 length*, so byte indices stay valid: the caret, the selection and
    /// every offset the input handler reports are indices into `content`, and a
    /// mask of a different length would put the caret in the wrong place.
    fn display_content(&self) -> SharedString {
        if !self.secret {
            return self.content.clone();
        }
        let mut masked = String::with_capacity(self.content.len());
        for character in self.content.chars() {
            masked.push(match character.len_utf8() {
                1 => '*',
                2 => '®',
                3 => '•',
                _ => '𑍈',
            });
        }
        masked.into()
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        cx.notify();
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let previous = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == previous {
                return;
            }
            self.select_to(previous, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let previous = self.previous_boundary(self.cursor_offset());
            self.move_to(previous, window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            self.move_to(next, window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            // A single-line field: newlines would either render as tofu or panic
            // the shaper, which asserts on them.
            self.replace_text_in_range(None, &text.replace(['\n', '\r'], " "), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Submitted(self.text()));
    }

    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        window.focus_next(cx);
    }

    fn focus_previous(&mut self, _: &FocusPrevious, window: &mut Window, cx: &mut Context<Self>) {
        window.focus_prev(cx);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        // Escape belongs to the focused editor first. In particular, settings
        // uses it to leave search mode and the server dialog uses it to cancel;
        // letting the action continue to the modal shell would close the whole
        // dialog as well.
        cx.emit(Cancelled);
        cx.stop_propagation();
    }

    fn on_mouse_down(
        &mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>,
    ) {
        // `track_focus` only associates the element with this handle; it does
        // not focus it. Explicitly focus before registering keyboard input so
        // fields inside a focus-trapping modal receive ordinary text and IME.
        self.focus_handle.focus(window, cx);
        self.is_selecting = true;
        window.request_virtual_keyboard();
        let offset = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(offset, window, cx);
        } else {
            self.move_to(offset, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let offset = self.index_for_mouse_position(event.position);
            self.select_to(offset, window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        line.closest_index_for_x(position.x - bounds.left())
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for character in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += character.len_utf16();
            utf8_offset += character.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for character in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += character.len_utf8();
            utf16_offset += character.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    /// The start of the character before `offset`.
    ///
    /// Character, not grapheme cluster: a cluster-wise walk needs
    /// `unicode-segmentation`, which gpui already depends on but does not
    /// re-export. Stepping over code points is the same behaviour the GTK entry
    /// had and costs nothing; the only difference is that a combining mark is
    /// stepped over on its own.
    fn previous_boundary(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.content.len());
        while offset > 0 && !self.content.is_char_boundary(offset) {
            offset -= 1;
        }
        self.content[..offset]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        if offset >= self.content.len() {
            return self.content.len();
        }
        let mut offset = offset.min(self.content.len());
        while offset < self.content.len() && !self.content.is_char_boundary(offset) {
            offset += 1;
        }
        match self.content[offset..].chars().next() {
            Some(character) => offset + character.len_utf8(),
            None => self.content.len(),
        }
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self, range_utf16: Range<usize>, actual_range: &mut Option<Range<usize>>,
        _window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self, _ignore_disabled_input: bool, _window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self, _window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self, range_utf16: Option<Range<usize>>, text: &str, window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + text + &self.content[range.end..]).into();
        self.selected_range = range.start + text.len()..range.start + text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed(self.text()));
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self, range_utf16: Option<Range<usize>>, new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>, window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());

        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or(range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;

        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed(self.text()));
        cx.notify();
    }

    fn bounds_for_range(
        &mut self, range_utf16: Range<usize>, bounds: Bounds<Pixels>, _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.display_content() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + last_layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self, point: Point<Pixels>, _window: &mut Window, _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.display_content() {
            return None;
        }
        Some(self.offset_to_utf16(last_layout.closest_index_for_x(line_point.x)))
    }
}

struct TextElement {
    input: gpui::Entity<TextInput>,
}

struct PrepaintState {
    line: Option<gpui::ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self, _id: Option<&GlobalElementId>, _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window, cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self, _id: Option<&GlobalElementId>, _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>, _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window, cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.display_content();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let placeholder_colour = input.theme.text_muted.opacity(0.7);
        let floating_label =
            !input.chrome && (input.focus_handle.is_focused(window) || !input.content.is_empty());

        let (display_text, text_color) = if content.is_empty() {
            (
                if floating_label {
                    SharedString::default()
                } else {
                    input.placeholder.clone()
                },
                placeholder_colour,
            )
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match input.marked_range.as_ref() {
            Some(marked_range) => vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect(),
            None => vec![run],
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let cursor_position = line.x_for_index(cursor);
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + cursor_position, bounds.top()),
                        size(px(1.0), bounds.bottom() - bounds.top()),
                    ),
                    input.theme.accent,
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            bounds.left() + line.x_for_index(selected_range.start),
                            bounds.top(),
                        ),
                        point(
                            bounds.left() + line.x_for_index(selected_range.end),
                            bounds.bottom(),
                        ),
                    ),
                    input.theme.accent.opacity(0.25),
                )),
                None,
            )
        };

        PrepaintState {
            line: Some(line),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self, _id: Option<&GlobalElementId>, _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>, _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState, window: &mut Window, cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection);
        }

        let Some(line) = prepaint.line.take() else {
            return;
        };
        // `paint` only fails when the glyphs were shaped for a different font
        // size than the current line height, which this element cannot cause: it
        // shapes afresh on every prepaint.
        line.paint(
            bounds.origin,
            window.line_height(),
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        )
        .ok();

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe(cx, |view, theme| view.theme = *theme));
        }
        let theme = self.theme;
        let chrome = self.chrome;
        let height = self.height;
        let floating_label =
            !chrome && (self.focus_handle.is_focused(window) || !self.content.is_empty());
        div()
            .relative()
            .flex()
            .items_center()
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_previous))
            .on_action(cx.listener(Self::cancel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .h(px(height))
            .when(chrome, |field| {
                field
                    .px_2()
                    .rounded_md()
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
            })
            .text_color(theme.text)
            .text_sm()
            .when(floating_label, |field| {
                field.pt(px(12.0)).child(
                    div()
                        .absolute()
                        .top(px(3.0))
                        .left_0()
                        .text_size(px(10.0))
                        .text_color(theme.text_muted)
                        .child(self.placeholder.clone()),
                )
            })
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl gpui::EventEmitter<Submitted> for TextInput {}
impl gpui::EventEmitter<Changed> for TextInput {}
impl gpui::EventEmitter<Cancelled> for TextInput {}

/// Binds the keys the field listens for. Called by whoever mounts one.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("backspace", Backspace, Some("TextInput")),
        gpui::KeyBinding::new("delete", Delete, Some("TextInput")),
        gpui::KeyBinding::new("left", Left, Some("TextInput")),
        gpui::KeyBinding::new("right", Right, Some("TextInput")),
        gpui::KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        gpui::KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        gpui::KeyBinding::new("ctrl-a", SelectAll, Some("TextInput")),
        gpui::KeyBinding::new("home", Home, Some("TextInput")),
        gpui::KeyBinding::new("end", End, Some("TextInput")),
        gpui::KeyBinding::new("ctrl-v", Paste, Some("TextInput")),
        gpui::KeyBinding::new("ctrl-c", Copy, Some("TextInput")),
        gpui::KeyBinding::new("ctrl-x", Cut, Some("TextInput")),
        gpui::KeyBinding::new("enter", Submit, Some("TextInput")),
        gpui::KeyBinding::new("tab", FocusNext, Some("TextInput")),
        gpui::KeyBinding::new("shift-tab", FocusPrevious, Some("TextInput")),
        gpui::KeyBinding::new("escape", Cancel, Some("TextInput")),
    ]);
}

/// A labelled field with its label above it, which is the shape every form here
/// uses.
/// A field with its caption above it.
///
/// The label is `impl Into<SharedString>` rather than `&'static str` because it
/// is a translated string, which is owned at every call site.
pub fn labelled(
    label: impl Into<SharedString>, input: gpui::Entity<TextInput>, theme: Theme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .child(
            div()
                .text_xs()
                .text_color(theme.text_muted)
                .child(label.into()),
        )
        .child(input)
}

/// The size the editable element fills, exposed so a caller can reserve space
/// without duplicating the constant.
pub const FIELD_HEIGHT: f32 = 32.0;
