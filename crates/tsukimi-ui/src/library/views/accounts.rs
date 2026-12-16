//! Server list, add-server and login, and per-account settings.
//!
//! Ported from `server_panel.rs`, `account_add.rs`, `account_settings.rs` and
//! `server_action_row.rs`. This is the screen a user meets first, so every step
//! is a real client call: the URL is probed against `System/Info/Public` to show
//! the server's name before asking for a password, and the login is
//! `Users/AuthenticateByName` with the token kept by the [`Session`].

use gpui::{
    Context,
    Entity,
    IntoElement,
    Render,
    SharedString,
    Window,
    div,
    prelude::*,
    px,
};
use tsukimi_core::{
    client::{
        JellyfinClient,
        normalize_server_url,
    },
    models::{
        Account,
        PublicServerInfo,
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
use crate::theme::Theme;
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

/// The heading for a probed server: the name it gives itself when it reports
/// one, else the selected protocol's brand.
///
/// `product_name` is a **display string only**. A fork calls itself whatever it
/// likes, so it must never be parsed to decide which protocol to speak —
/// `ServerType` is the only thing that does that.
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

/// The other protocol, for a "reconnect as" action.
fn other_server_type(server_type: ServerType) -> ServerType {
    match server_type {
        ServerType::Emby => ServerType::Jellyfin,
        ServerType::Jellyfin => ServerType::Emby,
    }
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
fn reconnect_on(session: &Session, account: &Account, server_type: ServerType) {
    if account.server_type() == server_type {
        return;
    }
    let mut repaired = account.clone();
    repaired.server_type = Some(server_type);
    session.use_account(&repaired);
}

/// The server list: the landing screen when nothing is signed in.
pub struct ServersView {
    nav: Nav,
    session: Session,
}

impl ServersView {
    pub fn new(nav: Nav) -> Self {
        let session = nav.session().clone();
        Self { nav, session }
    }

    fn account_row(
        &self, account: Account, theme: Theme, cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self
            .session
            .client()
            .is_some_and(|client| client.user_id() == account.user_id);
        let selected = account.clone();
        let removed = account.clone();
        // Which protocol this row reconnects on. Shown because two accounts on
        // one host can differ, and because a wrong choice here is the one thing
        // a user can fix from this screen.
        let server_type = account.server_type();

        div()
            .id(SharedString::from(format!(
                "account-{}-{}",
                account.server_url, account.user_id
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(theme.surface)
            .border_1()
            .border_color(if active { theme.accent } else { theme.border })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(if account.server_name.is_empty() {
                                account.server_url.clone()
                            } else {
                                account.server_name.clone()
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!(
                                "{} · {} · {}",
                                account.username,
                                account.server_url,
                                server_type.display_name()
                            )),
                    ),
            )
            .child(widgets::primary_button(
                "account-use",
                if active { t("Connected") } else { t("Connect") },
                theme,
                cx.listener(move |view, _, _, cx| {
                    view.session.use_account(&selected);
                    if view.session.is_signed_in() {
                        view.nav.jump(super::super::router::Route::Home, cx);
                    }
                    cx.notify();
                }),
            ))
            .child(widgets::ghost_button(
                "account-forget",
                t("Remove"),
                theme,
                cx.listener(move |view, _, _, cx| {
                    view.session.forget_account(&removed);
                    cx.notify();
                }),
            ))
            .child(widgets::ghost_button(
                // Id keyed on the account, not the label: it must be unique per
                // row and stable when the label changes protocol.
                SharedString::from(format!(
                    "account-protocol-{}-{}",
                    account.server_url, account.user_id
                )),
                t_fmt(
                    "Reconnect as {product}",
                    &[("product", other_server_type(server_type).display_name())],
                ),
                theme,
                cx.listener(move |view, _, _, cx| {
                    reconnect_on(&view.session, &account, other_server_type(server_type));
                    view.nav.jump(super::super::router::Route::Servers, cx);
                    cx.notify();
                }),
            ))
    }
}

impl Render for ServersView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::current(cx);
        let accounts = self.session.accounts();

        let mut container = div()
            .id("servers-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .p_4()
            .overflow_y_scroll()
            .child(div().text_2xl().text_color(theme.text).child(t("Servers")))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.text_muted)
                    .child(t("Pick a server to connect to, or add a new one.")),
            );

        if accounts.is_empty() {
            container = container.child(widgets::empty_block(
                &t("No servers yet. Add one to sign in."),
                theme,
            ));
        } else {
            for account in accounts {
                container = container.child(self.account_row(account, theme, cx));
            }
        }

        let nav = self.nav.clone();
        container.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(widgets::primary_button(
                    "add-server",
                    t("Add server"),
                    theme,
                    move |_, _, cx| nav.go(super::super::router::Route::AddServer, cx),
                )),
        )
    }
}

/// The add-server form: a URL, then a login.
pub struct AddServerView {
    nav: Nav,
    session: Session,
    /// Which protocol to speak. Chosen **before** the probe, because the probe
    /// is itself protocol-specific: Emby answers under `/emby/`, so a wrong
    /// choice fails at the first request rather than at login, and the failure
    /// looks like a dead server rather than a wrong protocol.
    server_type: ServerType,
    url: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    /// The probe result, which also carries the server's display name.
    server: Load<PublicServerInfo>,
    /// Set once the URL probe has succeeded, which is when the credential fields
    /// appear. Showing them before the URL is known invites a login against the
    /// wrong host.
    probed: bool,
    login: Load<()>,
    /// Set after a successful login so the button cannot be pressed twice.
    done: bool,
}

impl AddServerView {
    pub fn new(nav: Nav, cx: &mut Context<Self>) -> Self {
        let session = nav.session().clone();
        let theme = *Theme::current(cx);
        // Jellyfin is the default: it is the protocol the overwhelming majority
        // of installs speak, and it matches the account fallback for blobs that
        // predate the field (`Account::server_type`).
        let server_type = ServerType::Jellyfin;
        // The URL hint is an address, not prose: it stays as written.
        let url = cx.new(|cx| TextInput::new(theme, "https://jellyfin.example.com", cx));
        let username = cx.new(|cx| TextInput::new(theme, t("Username"), cx));
        let password = cx.new(|cx| TextInput::new(theme, t("Password"), cx));

        // Submitting the URL field probes it; submitting the password signs in.
        // Both live here rather than in the render tree so the key bindings work
        // wherever focus is.
        cx.subscribe(&url, |view, _, event: &text_input::Submitted, cx| {
            let text = event.0.clone();
            view.probe(text, cx);
        })
        .detach();

        Self {
            nav,
            session,
            server_type,
            url,
            username,
            password,
            server: Load::Idle,
            probed: false,
            login: Load::Idle,
            done: false,
        }
    }

    /// Switches the protocol and re-probes.
    ///
    /// A probe result belongs to the protocol it was fetched with, so keeping it
    /// across a switch would leave the "Continue" button offering a resolved
    /// server that was answered under a different base path. Re-probing costs one
    /// request and cannot be stale.
    fn set_server_type(&mut self, server_type: ServerType, cx: &mut Context<Self>) {
        if self.server_type == server_type {
            return;
        }
        self.server_type = server_type;
        // The credential half collapses back to hidden: it was only shown for a
        // server that has now been re-queried.
        self.probed = false;
        self.server = Load::Idle;
        self.login = Load::Idle;
        cx.notify();

        let raw = self.url.read(cx).text();
        if !raw.trim().is_empty() {
            self.probe(raw, cx);
        }
    }

    /// Resolves the typed URL against the server's public info.
    fn probe(&mut self, raw: String, cx: &mut Context<Self>) {
        let url = match normalize_server_url(&raw) {
            Ok(url) => url,
            Err(error) => {
                self.server = Load::Failed(super::super::data::describe(&error));
                self.probed = false;
                cx.notify();
                return;
            }
        };

        self.server = Load::Loading;
        cx.notify();

        let server_type = self.server_type;
        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                JellyfinClient::public_server_info_at(url, server_type).await
            })
            .await;

            this.update(cx, |view, cx| {
                // The user can switch protocols while this is in flight; a late
                // answer for the old one must not resurrect it as `probed`.
                if view.server_type != server_type {
                    return;
                }
                match result {
                    Ok(info) => {
                        view.server = Load::Ready(info);
                        view.probed = true;
                        view.login = Load::Idle;
                    }
                    Err(message) => {
                        view.server = Load::Failed(message);
                        view.probed = false;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Signs in and installs the session.
    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let raw = self.url.read(cx).text();
        let username = self.username.read(cx).text();
        let password = self.password.read(cx).text();

        if username.trim().is_empty() {
            self.login = Load::Failed(t("Enter a username."));
            cx.notify();
            return;
        }

        let url = match normalize_server_url(&raw) {
            Ok(url) => url,
            Err(error) => {
                self.login = Load::Failed(super::super::data::describe(&error));
                cx.notify();
                return;
            }
        };
        let server_name = match &self.server {
            Load::Ready(info) => info.server_name.clone(),
            _ => String::new(),
        };
        let server_type = self.server_type;

        self.login = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let mut client = JellyfinClient::new(url, server_type)?;
                let response = client.authenticate(&username, &password).await?;
                Ok((client, response))
            })
            .await;

            this.update(cx, |view, cx| {
                match result {
                    Ok((client, response)) => {
                        let name = if server_name.is_empty() {
                            response.user.name.clone()
                        } else {
                            server_name.clone()
                        };
                        view.session.signed_in(client, &response.user.name, &name);
                        view.login = Load::Ready(());
                        view.done = true;
                        view.nav.jump(super::super::router::Route::Home, cx);
                    }
                    Err(message) => {
                        view.login = Load::Failed(message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for AddServerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::current(cx);

        let server_type = self.server_type;
        let server_status: gpui::AnyElement = match &self.server {
            Load::Idle => widgets::empty_block(
                &t_fmt(
                    "Enter the URL of your {product} server.",
                    &[("product", server_type.display_name())],
                ),
                theme,
            ),
            Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(message, theme),
            Load::Ready(info) => div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.text)
                        .child(info.server_name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted)
                        // The server's own product string, which is what a fork
                        // will want to see; the selected protocol is only the
                        // fallback when it reports none.
                        .child(t_fmt(
                            "{product} {version}",
                            &[
                                ("product", product_label(info, server_type)),
                                ("version", &info.version),
                            ],
                        )),
                )
                .into_any_element(),
        };

        let mut form = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(420.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(t("Server type")),
                    )
                    .child(div().flex().flex_row().gap_1().children(
                        [ServerType::Jellyfin, ServerType::Emby].map(|option| {
                            let selected = option == server_type;
                            div()
                                .id(SharedString::from(protocol_id(option)))
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .cursor_pointer()
                                .text_xs()
                                .when(selected, |this| this.bg(theme.accent.opacity(0.25)))
                                .when(!selected, |this| this.bg(theme.surface))
                                .text_color(if selected {
                                    theme.text
                                } else {
                                    theme.text_muted
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.set_server_type(option, cx);
                                }))
                                .child(option.display_name())
                        }),
                    )),
            )
            .child(text_input::labelled(
                t("Server URL"),
                self.url.clone(),
                theme,
            ))
            .child(widgets::primary_button(
                "probe-server",
                t("Continue"),
                theme,
                cx.listener(|view, _, _, cx| {
                    let text = view.url.read(cx).text();
                    view.probe(text, cx);
                }),
            ))
            .child(server_status);

        if self.probed && !self.done {
            form = form
                .child(widgets::divider(theme))
                .child(text_input::labelled(
                    t("Username"),
                    self.username.clone(),
                    theme,
                ))
                .child(text_input::labelled(
                    t("Password"),
                    self.password.clone(),
                    theme,
                ))
                .child(widgets::primary_button(
                    "sign-in",
                    if self.login.is_loading() {
                        t("Signing in…")
                    } else {
                        t("Sign in")
                    },
                    theme,
                    cx.listener(|view, _, _, cx| view.sign_in(cx)),
                ));
        }

        match &self.login {
            Load::Idle => {}
            Load::Loading => form = form.child(widgets::spinner(theme)),
            Load::Failed(message) => form = form.child(widgets::error_block(message, theme)),
            Load::Ready(()) => {
                form = form.child(widgets::empty_block(&t("Signed in."), theme));
            }
        }

        div()
            .id("add-server-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .p_4()
            .overflow_y_scroll()
            .child(
                div()
                    .text_2xl()
                    .text_color(theme.text)
                    .child(t("Add server")),
            )
            .child(form)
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
}

impl AccountSettingsView {
    pub fn new(nav: Nav, cx: &mut Context<Self>) -> Self {
        let session = nav.session().clone();
        let theme = *Theme::current(cx);
        let password_current = cx.new(|cx| TextInput::new(theme, t("Current password"), cx));
        let password_new = cx.new(|cx| TextInput::new(theme, t("New password"), cx));
        let mut view = Self {
            nav,
            session,
            server: Load::Idle,
            password_current,
            password_new,
            password_state: Load::Idle,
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
                    Ok(()) => Load::Ready(()),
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
        self.nav.jump(super::super::router::Route::Servers, cx);
        cx.notify();
    }
}

impl Render for AccountSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = *Theme::current(cx);

        if !self.session.is_signed_in() {
            return div()
                .id("account-signed-out")
                .flex()
                .flex_col()
                .size_full()
                .p_4()
                .child(widgets::empty_block(&t("Not signed in."), theme))
                .into_any_element();
        }

        let mut container = div()
            .id("account-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .p_4()
            .overflow_y_scroll()
            .child(div().text_2xl().text_color(theme.text).child(t("Account")))
            .child(widgets::meta_line(
                &t("User"),
                self.session.user_name(),
                theme,
            ))
            .child(widgets::meta_line(
                &t("Server"),
                self.session.server_name(),
                theme,
            ));

        // Which protocol the live client is speaking. Read from the client, not
        // from the stored account: the account is what a *future* launch will
        // use, while this line is about the session in hand, and the two can
        // disagree right after a repair.
        if let Some(client) = self.session.client() {
            let server_type = client.server_type();
            container = container
                .child(widgets::meta_line(
                    &t("Server type"),
                    server_type.display_name().to_string(),
                    theme,
                ))
                .when(server_type == ServerType::Emby, |this| {
                    this.child(widgets::chip(t("Emby protocol"), theme))
                });
        }

        container = container.child(match &self.server {
            Load::Idle | Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(message, theme),
            Load::Ready(info) => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(widgets::meta_line(
                    &t("Version"),
                    info.version.clone(),
                    theme,
                ))
                .child(widgets::meta_line(
                    &t("Local address"),
                    info.local_address.clone(),
                    theme,
                ))
                .when(!info.wan_address.is_empty(), |this| {
                    this.child(widgets::meta_line(
                        &t("Remote address"),
                        info.wan_address.clone(),
                        theme,
                    ))
                })
                .into_any_element(),
        });

        // `Stateful<Div>` and `Div` are different types, so the second half is a
        // tail expression rather than a reassignment into `container`.
        container
            .child(widgets::divider(theme))
            .child(
                div()
                    .text_base()
                    .text_color(theme.text)
                    .child(t("Change password")),
            )
            .child(
                div()
                    .w(px(420.0))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(text_input::labelled(
                        t("Current password"),
                        self.password_current.clone(),
                        theme,
                    ))
                    .child(text_input::labelled(
                        t("New password"),
                        self.password_new.clone(),
                        theme,
                    ))
                    .child(widgets::primary_button(
                        "change-password",
                        t("Change password"),
                        theme,
                        cx.listener(|view, _, _, cx| view.change_password(cx)),
                    )),
            )
            .when_some(
                self.password_state.error().map(str::to_string),
                |this, message: String| this.child(widgets::error_block(&message, theme)),
            )
            .when(matches!(self.password_state, Load::Ready(())), |this| {
                this.child(widgets::empty_block(&t("Password changed."), theme))
            })
            .child(widgets::divider(theme))
            .child(widgets::ghost_button(
                "sign-out",
                t("Sign out"),
                theme,
                cx.listener(|view, _, _, cx| view.sign_out(cx)),
            ))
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
    /// request construction or on locally-built state, not on a live server.
    const HOST: &str = "http://127.0.0.1:9/";

    /// A session with no settings file, so nothing is written to the user's
    /// config directory while testing.
    fn detached_nav() -> Nav {
        Nav::new(SharedRouter::new(Route::AddServer), Session::detached())
    }

    // These two are `gpui::test` because they read a view's own state through a
    // `TestAppContext`. Everything below that builds a `JellyfinClient` is a plain
    // `#[test]`: gpui's test scheduler panics when a thread other than the test's
    // moves, and the client's tokio runtime thread qualifies — so a client built
    // inside `gpui::test` fails the whole binary at random.
    #[gpui::test]
    fn the_form_starts_on_jellyfin(cx: &mut TestAppContext) {
        // Existing accounts resolve to Jellyfin (`Account::server_type`), so the
        // form must agree or a migration-free upgrade would offer Emby by default.
        cx.update(|cx| Theme::set(cx, Theme::for_mode(crate::theme::Mode::Dark)));
        let view = cx.update(|cx| cx.new(|cx| AddServerView::new(detached_nav(), cx)));
        assert_eq!(
            view.read_with(cx, |view, _| view.server_type),
            ServerType::Jellyfin
        );
    }

    #[test]
    fn selecting_emby_switches_the_protocol_and_rebuilds_the_client() {
        // The construction `probe` and `sign_in` perform, with the same argument
        // the view holds. Deliberately a plain test: building a client spawns
        // nothing, but the client cache and HTTP stack do, and a `gpui::test`
        // fails the whole binary when any other thread moves — see the note on
        // `the_form_starts_on_jellyfin`.
        for (selection, expected_path) in [
            (
                ServerType::Emby,
                "http://127.0.0.1:9/emby/System/Info/Public",
            ),
            (
                ServerType::Jellyfin,
                "http://127.0.0.1:9/System/Info/Public",
            ),
        ] {
            let client = JellyfinClient::new(normalize_server_url(HOST).unwrap(), selection)
                .expect("a normalized URL must build a client");
            assert_eq!(client.server_type(), selection);
            assert_eq!(client.is_emby(), selection == ServerType::Emby);
            // The base path is the first thing that differs, so it is what a
            // wrong selection breaks before any credential is sent.
            assert_eq!(
                client.resolve_url("System/Info/Public").unwrap().as_str(),
                expected_path,
                "the probe path must follow the selected protocol"
            );
        }
    }

    #[gpui::test]
    fn switching_protocol_invalidates_a_probe_for_the_old_one(cx: &mut TestAppContext) {
        // The probe is protocol-specific, so a result fetched under Jellyfin must
        // not keep the credential fields open after the user switches to Emby —
        // that would sign in against a base path the probe never validated.
        cx.update(|cx| Theme::set(cx, Theme::for_mode(crate::theme::Mode::Dark)));
        let view = cx.update(|cx| cx.new(|cx| AddServerView::new(detached_nav(), cx)));

        view.update(cx, |view, cx| {
            view.server = Load::Ready(PublicServerInfo {
                server_name: "probe".into(),
                version: "10.9.0".into(),
                ..PublicServerInfo::default()
            });
            view.probed = true;
            view.set_server_type(ServerType::Emby, cx);
        });

        view.update(cx, |view, _| {
            assert!(!view.probed, "the old protocol's probe must not stay valid");
            assert!(matches!(view.server, Load::Idle));
        });
    }

    #[test]
    fn the_probe_hint_names_the_selected_protocol() {
        // The hint is built from the selection rather than hardcoded, so an Emby
        // user is not told to enter a Jellyfin URL.
        let jellyfin = t_fmt(
            "Enter the URL of your {product} server.",
            &[("product", ServerType::Jellyfin.display_name())],
        );
        let emby = t_fmt(
            "Enter the URL of your {product} server.",
            &[("product", ServerType::Emby.display_name())],
        );
        assert!(jellyfin.contains("Jellyfin"), "{jellyfin}");
        assert!(emby.contains("Emby"), "{emby}");
        assert_ne!(jellyfin, emby);
        // With no catalog installed the msgid survives with the placeholder
        // substituted; a translated catalog keeps the literal in the same place.
        assert!(!jellyfin.contains("{product}"), "{jellyfin}");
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
