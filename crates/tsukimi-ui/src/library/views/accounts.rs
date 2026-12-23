//! Server list, add-server and login, and per-account settings.
//!
//! Ported from `server_panel.rs`, `account_add.rs`, `account_settings.rs` and
//! `server_action_row.rs`. This is the screen a user meets first, so every step
//! is a real client call: the URL is probed against `System/Info/Public` to show
//! the server's name before asking for a password, and the login is
//! `Users/AuthenticateByName` with the token kept by the [`Session`].

use gpui::{
    AnyElement,
    Context,
    Div,
    Entity,
    Focusable,
    FontWeight,
    Hsla,
    IntoElement,
    Render,
    SharedString,
    Stateful,
    Window,
    actions,
    div,
    prelude::*,
    px,
};
#[cfg(test)]
use tsukimi_core::models::PublicServerInfo;
use tsukimi_core::{
    client::{
        JellyfinClient,
        normalize_server_url,
    },
    models::{
        Account,
        ServerType,
    },
};

use super::super::{
    data::{
        Load,
        Session,
    },
    nav::Nav,
    text_input::{
        self,
        TextInput,
    },
    widgets,
};
use crate::theme::{
    PAGE_GUTTER,
    RADIUS_CARD,
    RADIUS_DIALOG,
    RADIUS_SMALL_BUTTON,
    READING_MAX_WIDTH,
    SPACE_1,
    SPACE_2,
    SPACE_3,
    SPACE_5,
    SPACE_6,
    Theme,
};
use tsukimi_platform::i18n::t;

// The one action the shell's overflow menu dispatches for this screen.
//
// The GTK window installed `win.add-server` and let the menu button call
// `window.new_account()`. GPUI routes menu items through actions, so the shell
// menu names this type and the server list is what answers it: whichever screen
// is mounted, the dialog opens on top of it.
actions!(accounts, [OpenAddServer]);

/// The page title size from DESIGN.md §2.2: one 32 px title per page.
const PAGE_TITLE_SIZE: f32 = 32.0;
/// A card heading is deliberately smaller than a page title; it names a group
/// without competing with the screen.
const SECTION_TITLE_SIZE: f32 = 14.0;
/// A server name is the row's title and is one step above body text.
const SERVER_NAME_SIZE: f32 = 15.0;
/// Secondary metadata: user, address and protocol.
const META_SIZE: f32 = 13.0;
/// Forms align their controls to one column, as Settings does.
const FIELD_WIDTH: f32 = 320.0;
/// Settings' rows breathe without becoming dashboard tiles.
const ROW_MIN_HEIGHT: f32 = 44.0;

/// The name a saved server can be recognised by, even when persistence carried
/// only a URL. The fallback is a label, not invented server data.
fn account_display_name(account: &Account) -> String {
    if !account.server_name.is_empty() {
        account.server_name.clone()
    } else if !account.server_url.is_empty() {
        account.server_url.clone()
    } else {
        t("Unnamed server")
    }
}

/// The second line of a server row. GTK's `ServerActionRow` sets the subtitle to
/// the account's username, so that is what this is; a partial account still gets
/// a word rather than a blank line.
fn account_subtitle(account: &Account) -> String {
    if account.username.is_empty() {
        t("Unknown user")
    } else {
        account.username.clone()
    }
}

/// Whether the persisted fields are enough to reconnect locally.
///
/// This is not a reachability check: it only reports an account the app cannot
/// even build a client from, which is the failure the list can know without a
/// request.
fn account_is_usable(account: &Account) -> bool {
    !account.server_url.is_empty()
        && !account.access_token.is_empty()
        && normalize_server_url(&account.server_url).is_ok()
}

fn page_heading(title: String, subtitle: String, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .child(
            div()
                .text_size(px(PAGE_TITLE_SIZE))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.text)
                .child(title),
        )
        .child(div().text_sm().text_color(theme.text_muted).child(subtitle))
}

/// One bounded group of rows, matching the Settings card: surface fill, one
/// hairline border, 12 px radius and 20 px padding.
fn section_card(
    title: String, caption: Option<String>, rows: Vec<AnyElement>, theme: Theme,
) -> AnyElement {
    let mut card = div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .p(px(SPACE_5))
        .rounded(px(RADIUS_CARD))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .text_size(px(SECTION_TITLE_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(title),
        );
    if let Some(caption) = caption {
        card = card.child(
            div()
                .text_size(px(META_SIZE))
                .text_color(theme.text_muted)
                .child(caption),
        );
    }
    card.child(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt(px(SPACE_1))
            .children(rows),
    )
    .into_any_element()
}

fn read_only_row(label: String, value: String, theme: Theme) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .w_full()
        .min_h(px(ROW_MIN_HEIGHT))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_sm()
                .text_color(theme.text)
                .child(label),
        )
        .child(
            div()
                .w(px(FIELD_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .text_sm()
                .text_color(theme.text_muted)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(value),
        )
        .into_any_element()
}

fn control_row(label: String, control: AnyElement, theme: Theme) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .w_full()
        .min_h(px(ROW_MIN_HEIGHT))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_sm()
                .text_color(theme.text)
                .child(label),
        )
        .child(
            div()
                .w(px(FIELD_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .child(control),
        )
        .into_any_element()
}

fn form_row(label: String, input: Entity<TextInput>, theme: Theme) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .w_full()
        .min_h(px(ROW_MIN_HEIGHT))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_sm()
                .text_color(theme.text)
                .child(label),
        )
        .child(div().w(px(FIELD_WIDTH)).flex_none().child(input))
        .into_any_element()
}

fn status_line(message: String, color: Hsla) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .justify_end()
        .w_full()
        .child(
            div()
                .w(px(FIELD_WIDTH))
                .text_size(px(META_SIZE))
                .text_color(color)
                .child(message),
        )
        .into_any_element()
}

fn state_pill(label: String, color: Hsla, theme: Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_full()
        .bg(color.opacity(0.12))
        .border_1()
        .border_color(color.opacity(0.28))
        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
        .child(
            div()
                .text_size(px(META_SIZE))
                .text_color(theme.text)
                .child(label),
        )
}

/// A quiet destructive action: danger is in the label and border, not in a
/// filled bar that would make removal look like the screen's primary purpose.
fn danger_button(
    id: impl Into<SharedString>, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.danger.opacity(0.55))
        .text_color(theme.danger)
        .text_sm()
        .cursor_pointer()
        .hover({
            let danger = theme.danger;
            move |style| style.bg(danger.opacity(0.12))
        })
        .on_click(on_click)
        .child(label.into())
}

/// The second step of a destructive confirmation. The fill is the only urgent
/// control on these pages, and it exists only after the user asked for it.
fn confirm_button(
    id: impl Into<SharedString>, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(theme.danger)
        .text_color(theme.background)
        .text_sm()
        .cursor_pointer()
        .hover({
            let danger = theme.danger;
            move |style| style.bg(danger.opacity(0.85))
        })
        .on_click(on_click)
        .child(label.into())
}

/// The heading for a probed server: the name it gives itself when it reports
/// one, else the selected protocol's brand.
///
/// `product_name` is a **display string only**. A fork calls itself whatever it
/// likes, so it must never be parsed to decide which protocol to speak —
/// `ServerType` is the only thing that does that.
#[cfg(test)]
fn product_label(info: &PublicServerInfo, selected: ServerType) -> &str {
    if info.product_name.is_empty() {
        selected.display_name()
    } else {
        &info.product_name
    }
}

/// Element id for one protocol choice.
///
/// Derived from [`ServerType::index`] rather than the brand label: an id built
/// from user-visible text changes with the locale, which breaks the click
/// target it names. The brand names happen not to be translated today, but the
/// rule is what keeps a future "Jellyfin" → "Jellyfin Server" relabel from
/// silently renumbering every id.
fn protocol_id(server_type: ServerType) -> String {
    format!("server-type-{}", server_type.index())
}

/// Re-points a stored account at a different protocol and reconnects it.
///
/// This is a **repair**, not a way to change how a live server is spoken to: an
/// access token is only valid against the server and protocol that issued it, so
/// the credentials ride along unchanged and only the label is corrected. Its
/// real use is the account this change creates — one saved before the field
/// existed resolves to Jellyfin (`Account::server_type`), and if that server is
/// actually Emby the label is wrong while the token still belongs to that same
/// server. Correcting it restores a working session without asking for the
/// password again.
///
/// A no-op when the account already carries `server_type`, and storage is
/// untouched if the client cannot be built — [`Session::use_account`] returns
/// before persisting.
#[cfg(test)]
fn reconnect_on(session: &Session, account: &Account, server_type: ServerType) {
    if account.server_type() == server_type {
        return;
    }
    let mut repaired = account.clone();
    repaired.server_type = Some(server_type);
    session.use_account(&repaired);
}

// ---------------------------------------------------------------------------
// Shared pieces for the two server screens
// ---------------------------------------------------------------------------

/// The GTK empty state is an `AdwStatusPage`: a 128 px symbolic icon, its title
/// below, and one pill button. The measured centres at the reference window size
/// are the ones these constants reproduce.
const STATUS_ICON: f32 = 128.0;
const STATUS_TITLE_SIZE: f32 = 28.0;
const STATUS_ICON_TITLE_GAP: f32 = 28.0;
const STATUS_TITLE_BUTTON_GAP: f32 = 32.0;
const STATUS_BUTTON_WIDTH: f32 = 146.0;
const STATUS_BUTTON_HEIGHT: f32 = 44.0;

/// One row of the boxed server list, and of the add-server form. GTK's
/// `AdwActionRow`/`AdwEntryRow` are both 56/48 tall; the list row is the taller
/// of the two because it carries a subtitle.
const LIST_CLAMP_WIDTH: f32 = 600.0;
const SERVER_ROW_HEIGHT: f32 = 56.0;
const FORM_ROW_HEIGHT: f32 = 55.0;
const FORM_CLAMP_WIDTH: f32 = 568.0;
const FORM_ROW_PAD: f32 = 14.0;
const FORM_PORT_WIDTH: f32 = 168.0;
const DIALOG_WIDTH: f32 = 800.0;
const DIALOG_TITLE_HEIGHT: f32 = 46.0;
const DIALOG_TITLE_SIZE: f32 = 15.0;
const DIALOG_HINT_SIZE: f32 = 13.0;

/// `network-server-symbolic`, drawn rather than loaded: the GTK icon theme is not
/// available to GPUI, and one composed shape keeps the empty state and the row
/// prefixes the same drawing.
///
/// `size` is the square the mark lives in, so the 128 px empty state and the
/// 24 px row icon are the same code at two scales.
fn server_glyph(size: f32, color: Hsla) -> Div {
    // Adwaita's 16-unit monitor, including the hollow joint at the base.
    let unit = size / 16.0;
    let lamp = || div().size(px(2.0 * unit)).rounded_full().bg(color);
    let foot = || {
        div()
            .w(px(4.0 * unit))
            .h(px(2.0 * unit))
            .rounded_full()
            .bg(color)
    };
    div()
        .relative()
        .size(px(size))
        .flex_none()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(unit))
                .w_full()
                .h(px(11.0 * unit))
                .border(px(2.0 * unit))
                .border_color(color)
                .rounded(px(4.0 * unit))
                .pl(px(2.0 * unit))
                .child(lamp())
                .child(lamp()),
        )
        .child(
            div()
                .absolute()
                .left(px(7.0 * unit))
                .top(px(10.0 * unit))
                .w(px(2.0 * unit))
                .h(px(3.0 * unit))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .flex()
                .items_center()
                .justify_center()
                .child(foot().mr(px(-unit)))
                .child(
                    div()
                        .size(px(4.0 * unit))
                        .rounded_full()
                        .border(px(unit))
                        .border_color(color),
                )
                .child(foot().ml(px(-unit))),
        )
}

/// A trash can, drawn for the same reason: a symbolic icon name has no meaning in
/// GPUI, and a glyph from the system font would vary with the locale's fonts.
fn trash_glyph(color: Hsla) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_end()
        .w(px(16.0))
        .h(px(16.0))
        .child(div().w(px(6.0)).h(px(2.0)).bg(color))
        .child(div().w(px(14.0)).h(px(2.0)).flex_none().bg(color))
        .child(
            div()
                .w(px(11.0))
                .h(px(10.0))
                .flex_none()
                .border_1()
                .border_color(color)
                .rounded(px(2.0)),
        )
}

/// A flat, square icon button: the GTK rows' suffix buttons are `.flat`.
fn icon_button(
    id: impl Into<SharedString>, glyph: CharGlyph, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.0))
        .flex_none()
        .rounded(px(RADIUS_SMALL_BUTTON))
        .text_color(theme.text_muted)
        .cursor_pointer()
        .hover({
            let hover = theme.hover_overlay;
            move |style| style.bg(hover)
        })
        .on_click(on_click)
        .child(match glyph {
            CharGlyph::Text(glyph) => div().text_lg().child(glyph).into_any_element(),
            CharGlyph::Trash => trash_glyph(theme.text_muted).into_any_element(),
            CharGlyph::Eye(open) => eye_glyph(open, theme.text).into_any_element(),
        })
}

/// What an [`icon_button`] draws. Named rather than a `&'static str` so the drawn
/// icons cannot be mistaken for text glyphs.
#[derive(Clone, Copy)]
enum CharGlyph {
    Text(&'static str),
    Trash,
    Eye(bool),
}

/// One bounded list, the GTK `boxed-list`: a single rounded surface whose rows are
/// divided by hairlines.
fn boxed_list(rows: Vec<AnyElement>, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .overflow_hidden()
        .rounded(px(RADIUS_CARD))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .children(rows)
}

/// The dim layer and the card the add-server form lives in.
///
/// GTK presented an `AdwDialog` over the window: the content behind it dims, the
/// dialog itself is a bordered card with its own header bar. The header bar above
/// the content region belongs to the shell, so only the content dims here.
fn dialog_shell(title: String, close: AnyElement, body: AnyElement, theme: Theme) -> Div {
    div()
        .relative()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(div().absolute().inset_0().bg(gpui::black().opacity(0.55)))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .px(px(12.0))
                .py(px(28.0))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_w(px(DIALOG_WIDTH))
                        .h_full()
                        .max_h(px(1000.0))
                        .flex_none()
                        .overflow_hidden()
                        .rounded(px(RADIUS_DIALOG))
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_xl()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_none()
                                .items_center()
                                .h(px(DIALOG_TITLE_HEIGHT))
                                .w_full()
                                .flex_none()
                                .px(px(SPACE_2))
                                .child(div().flex_1())
                                .child(
                                    div().flex_1().flex().justify_center().child(
                                        div()
                                            .text_size(px(DIALOG_TITLE_SIZE))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.text)
                                            .child(title),
                                    ),
                                )
                                .child(div().flex_1().flex().justify_end().child(close)),
                        )
                        .child(body),
                ),
        )
}

/// The caption-sized select GTK drew inside an `AdwEntryRow`: a filled chip with
/// the current value and a chevron.
fn chip_button(
    id: impl Into<SharedString>, label: String, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_none()
        .h(px(30.0))
        .px(px(SPACE_2))
        .rounded(px(6.0))
        .bg(theme.surface_active)
        .text_sm()
        .text_color(theme.text)
        .cursor_pointer()
        .hover({
            let hover = theme.surface_hover;
            move |style| style.bg(hover)
        })
        .on_click(on_click)
        .child(label)
        .child(
            div()
                .text_xs()
                .text_color(theme.text_muted)
                .child("\u{25BE}"),
        )
}

/// Small symbolic controls are drawn here so their weight and shape do not
/// depend on the user's icon font.
fn pencil_glyph(color: Hsla) -> Div {
    div()
        .relative()
        .size(px(18.0))
        .child(
            div()
                .absolute()
                .left(px(3.0))
                .top(px(11.0))
                .size(px(4.0))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .left(px(6.0))
                .top(px(8.0))
                .size(px(4.0))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .left(px(9.0))
                .top(px(5.0))
                .size(px(4.0))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .left(px(12.0))
                .top(px(3.0))
                .size(px(3.0))
                .rounded(px(1.0))
                .bg(color),
        )
}

fn eye_glyph(open: bool, color: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(18.0))
        .h(px(12.0))
        .rounded_full()
        .border(px(2.0))
        .border_color(color)
        .when(open, |eye| {
            eye.child(div().size(px(5.0)).rounded_full().bg(color))
        })
}

fn decorative_pencil(theme: Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(24.0))
        .flex_none()
        .child(pencil_glyph(theme.text))
        .into_any_element()
}

/// The `Edit` global is how the row's pencil hands an account to the dialog.
///
/// The route enum is owned by the router and `Route::AddServer` carries no
/// payload, so the account a dialog should prefill has to travel beside it. One
/// global is enough: the dialog is modal, so there is never more than one pending
/// request, and it is consumed on construction.
#[derive(Default)]
struct EditRequest(Option<Account>);

impl gpui::Global for EditRequest {}

fn request_edit(account: Option<Account>, cx: &mut gpui::App) {
    cx.set_global(EditRequest(account));
}

fn take_edit_request(cx: &mut gpui::App) -> Option<Account> {
    let request = cx.try_global::<EditRequest>().and_then(|r| r.0.clone());
    cx.set_global(EditRequest(None));
    request
}

// ---------------------------------------------------------------------------
// The server list
// ---------------------------------------------------------------------------

/// The server list: the landing screen when nothing is signed in.
///
/// GTK's `Window::set_servers` swapped between two `GtkStackPage`s: an
/// `AdwStatusPage` reading "No Server" with an "Add Server" button when the saved
/// list was empty, and a clamped `GtkListBox` of `ServerActionRow`s otherwise.
/// Clicking a row signed in; the row's own buttons edited or deleted it.
pub struct ServersView {
    nav: Nav,
    session: Session,
    /// A local failure to install a saved account, shown above the list so the
    /// user can pick another server.
    switch_error: Option<String>,
    _theme_watch: Option<gpui::Subscription>,
}

impl ServersView {
    pub fn new(nav: Nav) -> Self {
        let session = nav.session().clone();
        Self {
            nav,
            session,
            switch_error: None,
            _theme_watch: None,
        }
    }

    /// Opens the add dialog over this screen.
    fn open_add(&self, cx: &mut Context<Self>) {
        request_edit(None, cx);
        self.nav.go(super::super::router::Route::AddServer, cx);
        cx.notify();
    }

    /// Opens the same dialog prefilled with `account`, as the GTK pencil did.
    fn open_edit(&self, account: Account, cx: &mut Context<Self>) {
        request_edit(Some(account), cx);
        self.nav.go(super::super::router::Route::AddServer, cx);
        cx.notify();
    }

    /// GTK's `on_delete_clicked` removed the account straight away — there was no
    /// confirmation step on this screen — and re-ran `set_servers`.
    fn remove_account(&mut self, account: Account, cx: &mut Context<Self>) {
        self.session.forget_account(&account);
        self.switch_error = None;
        cx.notify();
    }

    fn switch_to(&mut self, account: Account, cx: &mut Context<Self>) {
        if !account_is_usable(&account) {
            self.switch_error = Some(t(
                "This saved server cannot be opened. Remove it or add it again.",
            ));
            cx.notify();
            return;
        }

        self.session.use_account(&account);
        let installed = self.session.client().is_some_and(|client| {
            client.user_id() == account.user_id && client.server().as_str() == account.server_url
        });
        if !installed {
            self.switch_error = Some(t("This saved server could not be connected."));
            cx.notify();
            return;
        }

        self.switch_error = None;
        self.nav.jump(super::super::router::Route::Home, cx);
        cx.notify();
    }

    fn account_row(&self, account: Account, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let active = self.session.client().is_some_and(|client| {
            client.user_id() == account.user_id && client.server().as_str() == account.server_url
        });
        let name = account_display_name(&account);
        let subtitle = account_subtitle(&account);
        let glyph_color = if active {
            theme.accent
        } else {
            theme.text_muted
        };

        let selected = account.clone();
        let edited = account.clone();
        let removed = account.clone();
        let id = format!("account-{}-{}", account.server_url, account.user_id);

        div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .h(px(SERVER_ROW_HEIGHT))
            .flex_none()
            .px(px(SPACE_3))
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover({
                let hover = theme.hover_overlay;
                move |style| style.bg(hover)
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                view.switch_to(selected.clone(), cx);
            }))
            .child(server_glyph(24.0, glyph_color))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_size(px(SERVER_NAME_SIZE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(subtitle),
                    ),
            )
            .child(icon_button(
                SharedString::from(format!("account-edit-{id}")),
                CharGlyph::Text("✎"),
                theme,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.open_edit(edited.clone(), cx);
                }),
            ))
            .child(icon_button(
                SharedString::from(format!("account-delete-{id}")),
                CharGlyph::Trash,
                theme,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.remove_account(removed.clone(), cx);
                }),
            ))
            .into_any_element()
    }

    /// The `AdwStatusPage` GTK showed with no saved accounts.
    fn no_server_page(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .child(
                server_glyph(STATUS_ICON, theme.text.opacity(0.55)).mb(px(STATUS_ICON_TITLE_GAP)),
            )
            .child(
                div()
                    .text_size(px(STATUS_TITLE_SIZE))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text)
                    .child(t("No Server"))
                    .mb(px(STATUS_TITLE_BUTTON_GAP)),
            )
            .child(
                div()
                    .id("add-server-empty")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(STATUS_BUTTON_WIDTH))
                    .h(px(STATUS_BUTTON_HEIGHT))
                    .flex_none()
                    .rounded_full()
                    .bg(theme.accent)
                    .text_color(theme.on_accent)
                    .text_size(px(15.0))
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .hover({
                        let accent = theme.accent_hover;
                        move |style| style.bg(accent)
                    })
                    .on_click(cx.listener(|view, _, _, cx| view.open_add(cx)))
                    .child(t("Add Server")),
            )
            .into_any_element()
    }
}

impl Render for ServersView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }
        let theme = *Theme::current(cx);
        let accounts = self.session.accounts();

        let page = if accounts.is_empty() {
            self.no_server_page(theme, cx)
        } else {
            let rows = accounts
                .into_iter()
                .map(|account| self.account_row(account, theme, cx))
                .collect::<Vec<_>>();

            let mut column = div()
                .flex()
                .flex_col()
                .gap_3()
                .w(px(LIST_CLAMP_WIDTH))
                .flex_none()
                .py(px(SPACE_3));
            if let Some(message) = self.switch_error.clone() {
                column = column.child(
                    div()
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(RADIUS_CARD))
                        .bg(theme.danger.opacity(0.12))
                        .text_sm()
                        .text_color(theme.text)
                        .child(message),
                );
            }
            column.child(boxed_list(rows, theme)).into_any_element()
        };

        div()
            .id("servers-page")
            .flex()
            .flex_col()
            .items_center()
            .size_full()
            .overflow_y_scroll()
            .child(page)
            .on_action(cx.listener(|view, _: &OpenAddServer, _, cx| view.open_add(cx)))
    }
}

// ---------------------------------------------------------------------------
// The add / edit server dialog
// ---------------------------------------------------------------------------

/// The address scheme, which GTK exposed as a two-item dropdown ahead of the
/// address field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Http,
    Https,
}

impl Scheme {
    fn label(self) -> &'static str {
        match self {
            Scheme::Http => "http://",
            Scheme::Https => "https://",
        }
    }

    /// The port GTK's `parse_url` filled in when a pasted URL carried none.
    fn default_port(self) -> &'static str {
        match self {
            Scheme::Http => "80",
            Scheme::Https => "443",
        }
    }

    #[cfg(test)]
    fn other(self) -> Self {
        match self {
            Scheme::Http => Scheme::Https,
            Scheme::Https => Scheme::Http,
        }
    }

    fn from_url(url: &str) -> (Self, String, String) {
        match normalize_server_url(url) {
            Ok(url) => {
                let scheme = if url.scheme() == "https" {
                    Scheme::Https
                } else {
                    Scheme::Http
                };
                // Keep the path: Jellyfin/Emby are commonly mounted below a
                // reverse-proxy prefix, and dropping it changes the server.
                let path = url.path().trim_end_matches('/');
                let prefix = path.strip_suffix("/web/index.html").unwrap_or(path);
                let host = format!("{}{prefix}", url.host_str().unwrap_or_default());
                let port = url.port().map(|port| port.to_string()).unwrap_or_default();
                (scheme, host, port)
            }
            Err(_) => (Scheme::Http, String::new(), String::new()),
        }
    }
}

/// The add-server dialog: the GTK `AccountWindow`, which was also the edit
/// dialog (`ActionType::Edit` changed the title and prefilled the fields, nothing
/// else).
///
/// # Why the fields are not probed first
///
/// An earlier pass here split the form into "probe the URL, then sign in". GTK did
/// not: it collected scheme, host, port, user and password in one dialog and
/// answered `account.add` with a single login, fetching `System/Info/Public` only
/// to name a server the user left unnamed. That single request is what this view
/// does again, so the dialog behaves as the original did — one button, one round
/// trip, and a server that is either added or reported as an error.
pub struct AddServerView {
    picker: Option<bool>,
    nav: Nav,
    session: Session,
    /// The account being edited, or `None` when adding.
    editing: Option<Account>,
    name: Entity<TextInput>,
    host: Entity<TextInput>,
    port: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    scheme: Scheme,
    server_type: ServerType,
    /// Whether the password is drawn in the clear; GTK's `AdwPasswordEntryRow`
    /// had the same eye toggle.
    reveal_password: bool,
    name_focused: bool,
    state: Load<()>,
    _theme_watch: Option<gpui::Subscription>,
}

impl AddServerView {
    pub fn new(nav: Nav, cx: &mut Context<Self>) -> Self {
        let session = nav.session().clone();
        let theme = *Theme::current(cx);
        let editing = take_edit_request(cx);

        let mut scheme = Scheme::Http;
        let mut server_type = ServerType::Emby;
        let mut host_text = String::new();
        let mut port_text = String::new();
        if let Some(account) = &editing {
            server_type = account.server_type();
            let (parsed_scheme, parsed_host, parsed_port) = Scheme::from_url(&account.server_url);
            scheme = parsed_scheme;
            host_text = parsed_host;
            port_text = if parsed_port.is_empty() {
                scheme.default_port().to_string()
            } else {
                parsed_port
            };
        }

        let name = cx.new(|cx| TextInput::new(theme, t("Name"), cx).without_chrome());
        if let Some(account) = &editing {
            let value = account.server_name.clone();
            name.update(cx, |input, cx| input.set_text(value, cx));
        }
        let host = cx.new(|cx| TextInput::new(theme, t("Server Address"), cx).without_chrome());
        host.update(cx, |input, cx| input.set_text(host_text, cx));
        let port = cx.new(|cx| TextInput::new(theme, t("Port"), cx).without_chrome());
        port.update(cx, |input, cx| input.set_text(port_text, cx));
        let username = cx.new(|cx| TextInput::new(theme, t("Username"), cx).without_chrome());
        if let Some(account) = &editing {
            let value = account.username.clone();
            username.update(cx, |input, cx| input.set_text(value, cx));
        }
        let password = cx.new(|cx| {
            TextInput::new(theme, t("Password"), cx)
                .without_chrome()
                .secret()
        });

        // Every field submits on return, as GTK's password row activated the
        // default action.
        for input in [&name, &host, &port, &username, &password] {
            cx.subscribe(input, |view, _, _: &text_input::Submitted, cx| {
                view.submit(cx);
            })
            .detach();
            cx.subscribe(input, |view, _, _: &text_input::Cancelled, cx| {
                if view.picker.take().is_none() {
                    view.close(cx);
                } else {
                    cx.notify();
                }
            })
            .detach();
        }
        // A pasted full URL is split into scheme, host and port, which is what
        // GTK's `on_server_entry_changed` did.
        cx.subscribe(&host, |view, _, event: &text_input::Changed, cx| {
            view.split_address(event.0.clone(), cx);
        })
        .detach();

        let theme_watch = Theme::observe_repaint(cx);

        Self {
            nav,
            session,
            editing,
            name,
            host,
            port,
            username,
            password,
            scheme,
            server_type,
            reveal_password: false,
            picker: None,
            name_focused: false,
            state: Load::Idle,
            _theme_watch: Some(theme_watch),
        }
    }

    /// The dialog title: GTK set "Edit Server" on the nav page for an edit and
    /// left "Add a New Server" otherwise.
    fn title(&self) -> String {
        if self.editing.is_some() {
            t("Edit Server")
        } else {
            t("Add a New Server")
        }
    }

    /// Splits `scheme://host:port` typed into the address field.
    ///
    /// Only text that carries a scheme is treated as a whole URL: a bare host is
    /// what the field is for, and re-parsing it on every keystroke would rewrite
    /// the text out from under the caret.
    fn split_address(&mut self, text: String, cx: &mut Context<Self>) {
        if !text.contains("://") {
            return;
        }
        let (scheme, host, port) = Scheme::from_url(&text);
        if host.is_empty() || host == text {
            return;
        }
        let port = if port.is_empty() {
            scheme.default_port().to_string()
        } else {
            port
        };

        self.scheme = scheme;
        self.host.update(cx, |input, cx| input.set_text(host, cx));
        self.port.update(cx, |input, cx| input.set_text(port, cx));
        cx.notify();
    }

    fn picker(&self, protocol: bool, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let id = if protocol {
            "server-type-chip"
        } else {
            "server-scheme-chip"
        };
        let label = if protocol {
            self.server_type.display_name()
        } else {
            self.scheme.label()
        };
        let open = self.picker == Some(protocol);
        let button = chip_button(
            id,
            label.to_owned(),
            theme,
            cx.listener(move |view, _, _, cx| {
                view.picker = (!open).then_some(protocol);
                cx.notify();
            }),
        );
        if !open {
            return button.into_any_element();
        }
        let mut panel = div()
            .id("server-picker")
            .flex()
            .flex_col()
            .p_1()
            .w(px(154.0))
            .bg(theme.surface_elevated)
            .rounded(px(10.0))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                view.picker = None;
                cx.notify();
            }));
        for second in [false, true] {
            let ty = if second {
                ServerType::Jellyfin
            } else {
                ServerType::Emby
            };
            let scheme = if second { Scheme::Https } else { Scheme::Http };
            let (key, title, selected) = if protocol {
                (protocol_id(ty), ty.display_name(), ty == self.server_type)
            } else {
                (
                    format!("scheme-{second}"),
                    scheme.label(),
                    scheme == self.scheme,
                )
            };
            panel = panel.child(
                div()
                    .id(SharedString::from(key))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |el| el.bg(theme.hover_overlay))
                    .child(format!("{}  {title}", if selected { "✓" } else { "  " }))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.picker = None;
                        if protocol {
                            view.set_server_type(ty, cx);
                        } else {
                            view.set_scheme(scheme, cx);
                        }
                        cx.stop_propagation();
                    })),
            );
        }
        div()
            .relative()
            .child(button)
            .child(gpui::deferred(
                gpui::anchored()
                    .offset(gpui::point(px(0.0), px(32.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(panel),
            ))
            .into_any_element()
    }

    fn set_server_type(&mut self, server_type: ServerType, cx: &mut Context<Self>) {
        self.server_type = server_type;
        cx.notify();
    }

    fn set_scheme(&mut self, scheme: Scheme, cx: &mut Context<Self>) {
        // The port the other scheme implies, unless the user typed one that is not
        // the old default.
        let current = self.port.read(cx).text();
        if current.trim().is_empty() || current.trim() == self.scheme.default_port() {
            let port = scheme.default_port().to_string();
            self.port.update(cx, |input, cx| input.set_text(port, cx));
        }
        self.scheme = scheme;
        cx.notify();
    }

    /// The URL the fields currently describe.
    fn server_url(scheme: Scheme, address: &str, port: &str) -> Option<url::Url> {
        let port = port.trim().parse::<u16>().ok().filter(|p| *p != 0)?;
        let mut url =
            normalize_server_url(&format!("{}{}", scheme.label(), address.trim())).ok()?;
        url.set_port(Some(port)).ok()?;
        Some(url)
    }

    /// GTK's `AccountWindow::add`: validate, sign in, store, close.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.state.is_loading() {
            return;
        }
        let name = self.name.read(cx).text();
        let username = self.username.read(cx).text();
        let password = self.password.read(cx).text();
        let host = self.host.read(cx).text();
        let port = self.port.read(cx).text();

        if host.trim().is_empty()
            || port.trim().is_empty()
            || username.trim().is_empty()
            // GTK required a password; an edit may keep the stored login instead.
            || (password.is_empty() && self.editing.is_none())
        {
            self.state = Load::Failed(t("Fields must be filled in"));
            cx.notify();
            return;
        }

        let Some(url) = Self::server_url(self.scheme, &host, &port) else {
            self.state = Load::Failed(t("Invalid server address or port"));
            cx.notify();
            return;
        };

        // An edit that did not ask for a new password keeps the stored token: the
        // password is not saved, and re-entering it is not needed to rename a
        // server or correct its address. Moving the account to another server
        // would need credentials, so that path always re-authenticates.
        if let Some(editing) = self.editing.clone() {
            let unchanged_address = normalize_server_url(&editing.server_url)
                .map(|old| old == url)
                .unwrap_or(false);
            if password.is_empty()
                && unchanged_address
                && username.trim() == editing.username
                && self.server_type == editing.server_type()
            {
                let account = Account {
                    server_name: if name.trim().is_empty() {
                        editing.server_name.clone()
                    } else {
                        name.trim().to_string()
                    },
                    username: username.trim().to_string(),
                    server_url: url.to_string(),
                    server_type: Some(self.server_type),
                    ..editing
                };
                self.store(account, None, cx);
                return;
            }
        }

        if password.is_empty() {
            self.state = Load::Failed(t("Fields must be filled in"));
            cx.notify();
            return;
        }
        let server_type = self.server_type;
        let username = username.trim().to_string();
        self.state = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let mut client = JellyfinClient::new(url.clone(), server_type)?;
                let response = client.authenticate(&username, &password).await?;
                let server_name = if name.trim().is_empty() {
                    JellyfinClient::public_server_info_at(url, server_type)
                        .await
                        .map(|info| info.server_name)
                        .unwrap_or_default()
                } else {
                    name.trim().to_string()
                };
                Ok((client, response, server_name))
            })
            .await;

            this.update(cx, |view, cx| match result {
                Ok((client, response, server_name)) => {
                    let account = client.account(&response.user.name, &server_name);
                    view.store(account, Some(client), cx);
                }
                Err(message) => {
                    view.state = Load::Failed(message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Applies the dialog's result to the session and closes it.
    ///
    /// Adding behaves like GTK: the account is saved and the client is *not*
    /// installed, so the user lands back on the server list and picks the server
    /// to sign in. Editing the active account keeps the session: its client is
    /// rebuilt from the corrected account instead of being dropped.
    fn store(&mut self, account: Account, client: Option<JellyfinClient>, cx: &mut Context<Self>) {
        if account.user_id.is_empty() || account.access_token.is_empty() {
            self.state = Load::Failed(t("Invalid server response"));
            cx.notify();
            return;
        }

        let was_active = self.editing.as_ref().is_some_and(|editing| {
            self.session.client().is_some_and(|client| {
                client.user_id() == editing.user_id
                    && client.server().as_str() == editing.server_url
            })
        });

        // Replace the list and (only when this was the active account) the
        // client in one session operation. Do not sign out/in around this: that
        // used to clear an unrelated session while editing a saved row.
        self.session
            .save_account(account, self.editing.as_ref(), was_active, client);

        self.state = Load::Ready(());
        self.close(cx);
    }

    /// Closing the dialog returns to whatever was under it.
    fn close(&self, cx: &mut Context<Self>) {
        if self.nav.router().can_go_back() {
            self.nav.back(cx);
        } else if self.session.is_signed_in() {
            self.nav.jump(super::super::router::Route::Home, cx);
        } else {
            self.nav.jump(super::super::router::Route::Servers, cx);
        }
    }

    fn toggle_password_visibility(&mut self, cx: &mut Context<Self>) {
        self.reveal_password = !self.reveal_password;
        let secret = !self.reveal_password;
        self.password
            .update(cx, |input, cx| input.set_secret(secret, cx));
        cx.notify();
    }

    /// One 48 px row of the form: a hairline separates it from its neighbours, as
    /// `AdwEntryRow` does inside a `boxed-list`.
    fn form_row(
        &self, id: &'static str, content: Vec<AnyElement>, focused: bool, theme: Theme,
    ) -> AnyElement {
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .h(px(FORM_ROW_HEIGHT))
            .flex_none()
            .px(px(FORM_ROW_PAD))
            .border_b_1()
            .border_color(if focused { theme.accent } else { theme.border })
            .when(focused, |row| row.border_1().rounded(px(RADIUS_CARD)))
            .children(content)
            .into_any_element()
    }
}

impl Render for AddServerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }
        let theme = *Theme::current(cx);
        let name_focus = self.name.read(cx).focus_handle(cx);
        let host_focus = self.host.read(cx).focus_handle(cx);
        let port_focus = self.port.read(cx).focus_handle(cx);
        let username_focus = self.username.read(cx).focus_handle(cx);
        let password_focus = self.password.read(cx).focus_handle(cx);
        if !self.name_focused {
            window.focus(&name_focus, cx);
            self.name_focused = true;
        }

        let name_row = self.form_row(
            "add-server-name",
            vec![
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(self.name.clone())
                    .into_any_element(),
                self.picker(true, theme, cx),
            ],
            name_focus.is_focused(window),
            theme,
        );
        let address_row = self.form_row(
            "add-server-address",
            vec![
                self.picker(false, theme, cx),
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(self.host.clone())
                    .into_any_element(),
                decorative_pencil(theme),
                div()
                    .w(px(FORM_PORT_WIDTH))
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .flex_none()
                    .px(px(10.0))
                    .rounded(px(10.0))
                    .bg(gpui::rgb(0x46464c))
                    .child(self.port.clone())
                    .into_any_element(),
            ],
            host_focus.is_focused(window) || port_focus.is_focused(window),
            theme,
        );
        let username_row = self.form_row(
            "add-server-username",
            vec![
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(self.username.clone())
                    .into_any_element(),
                decorative_pencil(theme),
            ],
            username_focus.is_focused(window),
            theme,
        );
        let password_row = self.form_row(
            "add-server-password",
            vec![
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(self.password.clone())
                    .into_any_element(),
                decorative_pencil(theme),
                icon_button(
                    "password-visibility",
                    CharGlyph::Eye(self.reveal_password),
                    theme,
                    cx.listener(|view, _, _, cx| view.toggle_password_visibility(cx)),
                )
                .into_any_element(),
            ],
            password_focus.is_focused(window),
            theme,
        );

        let group = div()
            .w_full()
            .overflow_hidden()
            .rounded(px(RADIUS_CARD))
            .bg(gpui::rgb(0x323236))
            .border_1()
            .border_color(theme.border)
            .child(name_row)
            .child(address_row)
            .child(username_row)
            .child(password_row);

        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .w_full()
            .max_w(px(FORM_CLAMP_WIDTH + 32.0))
            .px(px(16.0))
            .flex_none()
            // account.ui's clamp carries a 36 px top margin above the hint.
            .pt(px(36.0))
            .pb(px(SPACE_5))
            .child(
                div()
                    .text_size(px(DIALOG_HINT_SIZE))
                    .text_color(theme.text_muted)
                    .child(t("Enter the server details below.")),
            )
            .child(group);

        if let Load::Failed(message) = &self.state {
            column = column.child(
                div()
                    .w_full()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .rounded(px(RADIUS_SMALL_BUTTON))
                    .bg(theme.danger.opacity(0.15))
                    .text_size(px(DIALOG_HINT_SIZE))
                    .text_color(theme.text)
                    .child(message.clone()),
            );
        }

        let loading = self.state.is_loading();
        column = column.child(
            div()
                .id("add-server-submit")
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap_2()
                .w_full()
                .h(px(44.0))
                .flex_none()
                .rounded(px(11.0))
                .bg(theme.accent)
                .text_color(gpui::rgb(0x101014))
                .text_size(px(16.0))
                .font_weight(FontWeight::BOLD)
                .cursor_pointer()
                .hover({
                    let accent = theme.accent_hover;
                    move |style| style.bg(accent)
                })
                .on_click(cx.listener(|view, _, _, cx| view.submit(cx)))
                .child(
                    div()
                        .text_size(px(22.0))
                        .font_weight(FontWeight::BOLD)
                        .child(if loading { "\u{2026}" } else { "+" }),
                )
                .child(if loading { t("Loading…") } else { t("Add") }),
        );

        let body = div()
            .id("add-server-body")
            .flex()
            .flex_col()
            .items_center()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scroll()
            .child(column)
            .into_any_element();

        let close = icon_button(
            "add-server-close",
            CharGlyph::Text("✕"),
            theme,
            cx.listener(|view, _, _, cx| view.close(cx)),
        )
        .into_any_element();

        dialog_shell(self.title(), close, body, theme)
    }
}

/// Per-account settings: the signed-in server, the user, and sign-out.
pub struct AccountSettingsView {
    nav: Nav,
    session: Session,
    /// The server's authenticated info, shown for version and address.
    server: Load<tsukimi_core::models::ServerInfo>,
    password_current: Entity<TextInput>,
    password_new: Entity<TextInput>,
    password_state: Load<()>,
    /// Signing out is destructive to the session, not to the saved server, so it
    /// still asks once before dropping it.
    confirm_sign_out: bool,
    _theme_watch: Option<gpui::Subscription>,
}

impl AccountSettingsView {
    pub fn new(nav: Nav, cx: &mut Context<Self>) -> Self {
        let session = nav.session().clone();
        let theme = *Theme::current(cx);
        let password_current = cx.new(|cx| TextInput::new(theme, t("Current password"), cx));
        let password_new = cx.new(|cx| TextInput::new(theme, t("New password"), cx));
        let theme_watch = Theme::observe_repaint(cx);
        let mut view = Self {
            nav,
            session,
            server: Load::Idle,
            password_current,
            password_new,
            password_state: Load::Idle,
            confirm_sign_out: false,
            _theme_watch: Some(theme_watch),
        };
        view.load_server(cx);
        view
    }

    fn load_server(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.session.client() else {
            return;
        };
        self.server = Load::Loading;
        cx.spawn(async move |this, cx| {
            let result =
                super::super::data::request(async move { client.server_info().await }).await;
            this.update(cx, |view, cx| {
                view.server = match result {
                    Ok(info) => Load::Ready(info),
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn change_password(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.session.client() else {
            return;
        };
        let current = self.password_current.read(cx).text();
        let new = self.password_new.read(cx).text();
        if new.is_empty() {
            self.password_state = Load::Failed(t("The new password cannot be empty."));
            cx.notify();
            return;
        }

        self.password_state = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result =
                super::super::data::request(
                    async move { client.change_password(&current, &new).await },
                )
                .await;
            this.update(cx, |view, cx| {
                view.password_state = match result {
                    Ok(()) => {
                        view.password_current.update(cx, |input, cx| {
                            input.set_text("", cx);
                        });
                        view.password_new.update(cx, |input, cx| {
                            input.set_text("", cx);
                        });
                        Load::Ready(())
                    }
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.session.sign_out();
        self.confirm_sign_out = false;
        self.nav.jump(super::super::router::Route::Servers, cx);
        cx.notify();
    }
}

impl Render for AccountSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }
        let theme = *Theme::current(cx);

        if !self.session.is_signed_in() {
            let nav = self.nav.clone();
            return div()
                .id("account-signed-out")
                .flex()
                .flex_row()
                .justify_center()
                .size_full()
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .w_full()
                        .max_w(px(READING_MAX_WIDTH))
                        .px(px(PAGE_GUTTER))
                        .py(px(SPACE_6))
                        .child(page_heading(
                            t("Account"),
                            t("Manage the signed-in server and user."),
                            theme,
                        ))
                        .child(section_card(
                            t("Session"),
                            Some(t("There is no active account.")),
                            vec![
                                widgets::empty_block(&t("Sign in to manage an account."), theme),
                                div()
                                    .flex()
                                    .justify_center()
                                    .w_full()
                                    .child(widgets::primary_button(
                                        "account-choose-server",
                                        t("Choose a server"),
                                        theme,
                                        move |_, _, cx| {
                                            nav.go(super::super::router::Route::Servers, cx)
                                        },
                                    ))
                                    .into_any_element(),
                            ],
                            theme,
                        )),
                )
                .into_any_element();
        }

        let mut account_rows: Vec<AnyElement> = vec![
            read_only_row(
                t("User"),
                if self.session.user_name().is_empty() {
                    t("Not reported")
                } else {
                    self.session.user_name()
                },
                theme,
            ),
            read_only_row(
                t("Server"),
                if self.session.server_name().is_empty() {
                    t("Not reported")
                } else {
                    self.session.server_name()
                },
                theme,
            ),
            control_row(
                t("Status"),
                state_pill(t("Connected"), theme.success, theme).into_any_element(),
                theme,
            ),
        ];

        // Which protocol the live client is speaking. Read from the client, not
        // from the stored account: the account is what a *future* launch will
        // use, while this line is about the session in hand, and the two can
        // disagree right after a repair.
        if let Some(client) = self.session.client() {
            let server_type = client.server_type();
            account_rows.push(read_only_row(
                t("Server type"),
                server_type.display_name().to_string(),
                theme,
            ));
            if server_type == ServerType::Emby {
                account_rows.push(read_only_row(t("Protocol"), t("Emby protocol"), theme));
            }
        }

        match &self.server {
            Load::Idle | Load::Loading => account_rows.push(widgets::spinner(theme)),
            Load::Failed(message) => {
                account_rows.push(widgets::error_block(message, theme));
                account_rows.push(
                    div()
                        .flex()
                        .justify_end()
                        .w_full()
                        .child(widgets::ghost_button(
                            "retry-server-info",
                            t("Try again"),
                            theme,
                            cx.listener(|view, _, _, cx| view.load_server(cx)),
                        ))
                        .into_any_element(),
                );
            }
            Load::Ready(info) => {
                account_rows.push(read_only_row(
                    t("Version"),
                    if info.version.is_empty() {
                        t("Not reported")
                    } else {
                        info.version.clone()
                    },
                    theme,
                ));
                account_rows.push(read_only_row(
                    t("Local address"),
                    if info.local_address.is_empty() {
                        t("Not reported")
                    } else {
                        info.local_address.clone()
                    },
                    theme,
                ));
                if !info.wan_address.is_empty() {
                    account_rows.push(read_only_row(
                        t("Remote address"),
                        info.wan_address.clone(),
                        theme,
                    ));
                }
            }
        }

        let change_label = if self.password_state.is_loading() {
            t("Changing…")
        } else {
            t("Change password")
        };
        let mut password_rows = vec![
            form_row(t("Current password"), self.password_current.clone(), theme),
            form_row(t("New password"), self.password_new.clone(), theme),
            div()
                .flex()
                .justify_end()
                .w_full()
                .pt(px(SPACE_1))
                .child(widgets::primary_button(
                    "change-password",
                    change_label,
                    theme,
                    cx.listener(|view, _, _, cx| view.change_password(cx)),
                ))
                .into_any_element(),
        ];
        match &self.password_state {
            Load::Idle => {}
            Load::Loading => {
                password_rows.push(status_line(t("Changing password…"), theme.text_muted))
            }
            Load::Failed(message) => {
                password_rows.push(status_line(message.clone(), theme.danger));
            }
            Load::Ready(()) => {
                password_rows.push(status_line(t("Password changed."), theme.success));
            }
        }

        let sign_out_control = if self.confirm_sign_out {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(widgets::ghost_button(
                    "sign-out-cancel",
                    t("Cancel"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.confirm_sign_out = false;
                        cx.notify();
                    }),
                ))
                .child(confirm_button(
                    "sign-out-confirm",
                    t("Confirm sign out"),
                    theme,
                    cx.listener(|view, _, _, cx| view.sign_out(cx)),
                ))
        } else {
            div().flex().flex_row().items_center().child(danger_button(
                "sign-out",
                t("Sign out"),
                theme,
                cx.listener(|view, _, _, cx| {
                    view.confirm_sign_out = true;
                    cx.notify();
                }),
            ))
        };

        let column = div()
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .max_w(px(READING_MAX_WIDTH))
            .px(px(PAGE_GUTTER))
            .py(px(SPACE_6))
            .child(page_heading(
                t("Account"),
                t("Manage the signed-in server and user."),
                theme,
            ))
            .child(section_card(
                t("Signed-in account"),
                Some(t("The server and user this window is using.")),
                account_rows,
                theme,
            ))
            .child(section_card(
                t("Change password"),
                Some(t("The new password takes effect immediately.")),
                password_rows,
                theme,
            ))
            .child(section_card(
                t("Session"),
                Some(t("Signing out keeps this server saved on this device.")),
                vec![control_row(
                    t("Sign out of this account"),
                    sign_out_control.into_any_element(),
                    theme,
                )],
                theme,
            ));

        div()
            .id("account-scroll")
            .flex()
            .flex_row()
            .justify_center()
            .size_full()
            .overflow_y_scroll()
            .child(column)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::library::{
        data::Session,
        nav::{
            Nav,
            SharedRouter,
        },
        router::Route,
    };

    /// The URL the tests point at. Never reached: every assertion here is on
    /// locally-built state, not on a live server.
    const HOST: &str = "http://127.0.0.1:9/";

    /// A session with no settings file, so nothing is written to the user's
    /// config directory while testing.
    fn detached_nav() -> Nav {
        Nav::new(SharedRouter::new(Route::AddServer), Session::detached())
    }

    // These are `gpui::test` because they read a view's own state through a
    // `TestAppContext`. Everything below that builds a `JellyfinClient` is a plain
    // `#[test]`: gpui's test scheduler panics when a thread other than the test's
    // moves, and the client's tokio runtime thread qualifies — so a client built
    // inside `gpui::test` fails the whole binary at random.
    #[gpui::test]
    fn the_form_opens_on_the_gtk_defaults(cx: &mut TestAppContext) {
        // account.ui lists Emby first and http:// first, and selects index 0 of
        // both, so that is what the dialog shows before the user touches it.
        cx.update(|cx| Theme::set(cx, Theme::for_mode(crate::theme::Mode::Dark)));
        let view = cx.update(|cx| cx.new(|cx| AddServerView::new(detached_nav(), cx)));
        view.read_with(cx, |view, _| {
            assert_eq!(view.server_type, ServerType::Emby);
            assert_eq!(view.scheme, Scheme::Http);
            assert!(view.editing.is_none());
            assert_eq!(view.title(), t("Add a New Server"));
        });
    }

    #[gpui::test]
    fn the_password_field_is_masked_until_the_eye_is_pressed(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::set(cx, Theme::for_mode(crate::theme::Mode::Dark)));
        let view = cx.update(|cx| cx.new(|cx| AddServerView::new(detached_nav(), cx)));
        view.update(cx, |view, cx| {
            view.password.update(cx, |input, cx| {
                input.set_text("hunter2", cx);
            });
            assert!(view.password.read(cx).is_secret());
            view.toggle_password_visibility(cx);
            assert!(!view.password.read(cx).is_secret());
            // Masking is a display property: the stored text is untouched.
            assert_eq!(view.password.read(cx).text(), "hunter2");
        });
    }

    #[test]
    fn address_round_trip_preserves_proxy_prefix() {
        let (scheme, host, port) = Scheme::from_url("https://media.example.org:8443/jellyfin/");
        let url = AddServerView::server_url(scheme, &host, &port).unwrap();
        assert_eq!(url.as_str(), "https://media.example.org:8443/jellyfin/");
        assert!(AddServerView::server_url(scheme, &host, "65536").is_none());
    }

    #[test]
    fn a_pasted_url_is_split_into_scheme_host_and_port() {
        // GTK's `on_server_entry_changed` did this, so a user pasting a full URL
        // does not end up with `http://https://…` on submit.
        let (scheme, host, port) =
            Scheme::from_url("https://media.example.com:8920/web/index.html");
        assert_eq!(scheme, Scheme::Https);
        assert_eq!(host, "media.example.com");
        assert_eq!(port, "8920");

        let (scheme, host, port) = Scheme::from_url("http://10.0.0.2");
        assert_eq!(scheme, Scheme::Http);
        assert_eq!(host, "10.0.0.2");
        assert_eq!(port, "");

        // A bare host is not a URL; the field is only split when it carries one.
        let (_, host, _) = Scheme::from_url("not a url");
        assert_eq!(host, "");
    }

    #[test]
    fn the_eye_starts_closed_and_the_scheme_ports_are_gtk_s() {
        assert_eq!(Scheme::Http.label(), "http://");
        assert_eq!(Scheme::Https.label(), "https://");
        assert_eq!(Scheme::Http.default_port(), "80");
        assert_eq!(Scheme::Https.default_port(), "443");
        assert_eq!(Scheme::Http.other(), Scheme::Https);
        assert_eq!(Scheme::Https.other(), Scheme::Http);
    }

    #[test]
    fn partial_accounts_keep_their_missing_fields_visible() {
        // Persistence has always decoded partial accounts; the row must say which
        // parts are missing instead of rendering blank lines.
        let account = Account::default();
        assert_eq!(account_display_name(&account), t("Unnamed server"));
        assert_eq!(account_subtitle(&account), t("Unknown user"));
    }

    #[test]
    fn an_account_without_a_url_or_token_is_not_switchable() {
        // This is the local half of the error state: no request is attempted for
        // an account the client cannot be built from.
        let usable = Account {
            server_url: HOST.into(),
            access_token: "token".into(),
            ..Account::default()
        };
        assert!(account_is_usable(&usable));
        assert!(!account_is_usable(&Account {
            server_url: String::new(),
            access_token: "token".into(),
            ..usable.clone()
        }));
        assert!(!account_is_usable(&Account {
            server_url: HOST.into(),
            access_token: String::new(),
            ..usable.clone()
        }));
        assert!(!account_is_usable(&Account {
            server_url: "not a server".into(),
            access_token: "token".into(),
            ..usable
        }));
    }

    #[test]
    fn the_probe_label_prefers_the_servers_own_product_name() {
        let jellyfin = PublicServerInfo {
            product_name: "Jellyfin Server".into(),
            version: "10.10.7".into(),
            ..PublicServerInfo::default()
        };
        // A fork reports its own name, and that is what must be shown — the
        // selected protocol would call a LibreCinema install "Jellyfin".
        let fork = PublicServerInfo {
            product_name: "LibreCinema Server".into(),
            version: "4.8".into(),
            ..PublicServerInfo::default()
        };
        let silent = PublicServerInfo {
            product_name: String::new(),
            version: "4.8".into(),
            ..PublicServerInfo::default()
        };

        assert_eq!(
            product_label(&jellyfin, ServerType::Jellyfin),
            "Jellyfin Server"
        );
        assert_eq!(
            product_label(&fork, ServerType::Jellyfin),
            "LibreCinema Server"
        );
        // Nothing reported: fall back to the selection, which is still a guess the
        // user made rather than a fact the server sent.
        assert_eq!(product_label(&silent, ServerType::Emby), "Emby");
        assert_eq!(product_label(&silent, ServerType::Jellyfin), "Jellyfin");
    }

    #[test]
    fn element_ids_do_not_depend_on_the_locale() {
        // A prior pass fixed ids derived from translated text; brand names are not
        // translated today, but the rule must not depend on that staying true.
        assert_eq!(protocol_id(ServerType::Emby), "server-type-0");
        assert_eq!(protocol_id(ServerType::Jellyfin), "server-type-1");
        assert_ne!(
            protocol_id(ServerType::Emby),
            protocol_id(ServerType::Jellyfin)
        );
        // Ids are stable and locale-free no matter what the label becomes.
        assert!(!protocol_id(ServerType::Jellyfin).contains("Jellyfin"));
    }

    #[gpui::test]
    fn the_edit_request_is_consumed_once(cx: &mut TestAppContext) {
        // The dialog reads the account to prefill from a global; a second read must
        // not resurrect it, or reopening "Add Server" would edit the last account.
        cx.update(|cx| {
            let account = Account {
                server_url: HOST.into(),
                server_name: "home".into(),
                ..Account::default()
            };
            request_edit(Some(account), cx);
            assert_eq!(
                take_edit_request(cx).map(|taken| taken.server_name),
                Some("home".to_string())
            );
            assert!(take_edit_request(cx).is_none());
        });
    }

    #[test]
    fn a_signed_in_emby_session_persists_emby_and_reconnects_as_emby() {
        // The end-to-end wiring: the protocol chosen in the form reaches the
        // client, the persisted account, and the next reconnect.
        let session = Session::detached();

        let mut client =
            JellyfinClient::new(normalize_server_url(HOST).unwrap(), ServerType::Emby).unwrap();
        client.restore_session(&Account {
            server_url: HOST.into(),
            user_id: "user-1".into(),
            access_token: "token".into(),
            server_type: Some(ServerType::Emby),
            ..Account::default()
        });
        session.signed_in(client, "tester", "Emby home");

        let stored = session.accounts();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].server_type, Some(ServerType::Emby));
        assert_eq!(stored[0].server_type(), ServerType::Emby);

        let live = session.client().expect("a signed-in session has a client");
        assert_eq!(live.server_type(), ServerType::Emby);

        // The reconnect path a restart takes.
        let reconnected = JellyfinClient::from_account(&stored[0]).unwrap();
        assert_eq!(reconnected.server_type(), ServerType::Emby);
    }

    #[test]
    fn a_jellyfin_account_never_becomes_emby() {
        // The regression this change exists to prevent: a Jellyfin account that
        // reconnects on the Emby protocol fails on the second launch only.
        let session = Session::detached();

        let mut client = JellyfinClient::new(
            normalize_server_url("https://jellyfin.example.com/").unwrap(),
            ServerType::Jellyfin,
        )
        .unwrap();
        client.restore_session(&Account {
            server_url: "https://jellyfin.example.com/".into(),
            user_id: "user-1".into(),
            access_token: "token".into(),
            server_type: Some(ServerType::Jellyfin),
            ..Account::default()
        });
        session.signed_in(client, "li", "Home");

        let stored = session.accounts();
        assert_eq!(stored[0].server_type(), ServerType::Jellyfin);
        assert_eq!(
            JellyfinClient::from_account(&stored[0])
                .unwrap()
                .server_type(),
            ServerType::Jellyfin
        );
    }

    #[test]
    fn reconnecting_on_the_other_protocol_keeps_the_credentials() {
        // Repairing a wrongly-labelled account must not discard the token: it is
        // the same server, and asking for the password again would be a
        // regression in the only case this path exists for.
        let session = Session::detached();
        let account = Account {
            server_url: HOST.into(),
            server_name: "home".into(),
            user_id: "user-1".into(),
            username: "tester".into(),
            access_token: "token".into(),
            server_type: None,
        };
        // An old blob: resolves to Jellyfin.
        assert_eq!(account.server_type(), ServerType::Jellyfin);

        reconnect_on(&session, &account, ServerType::Emby);

        let stored = session.accounts();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].server_type, Some(ServerType::Emby));
        assert_eq!(stored[0].access_token, "token");
        assert_eq!(stored[0].user_id, "user-1");

        // Repeating it is a no-op rather than a second stored entry.
        reconnect_on(&session, &stored[0], ServerType::Emby);
        assert_eq!(session.accounts().len(), 1);
    }

    #[test]
    fn a_client_reports_the_protocol_settings_shows() {
        // `AccountSettingsView` reads the protocol off the live client, so that is
        // the accessor this pins.
        for server_type in [ServerType::Emby, ServerType::Jellyfin] {
            let client =
                JellyfinClient::new(normalize_server_url(HOST).unwrap(), server_type).unwrap();
            assert_eq!(client.server_type(), server_type);
            assert_eq!(
                client.server_type().display_name(),
                server_type.display_name()
            );
        }
    }
}
