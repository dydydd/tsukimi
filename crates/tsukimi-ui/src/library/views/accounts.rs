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
                            .child(format!("{} · {}", account.username, account.server_url)),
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
            url,
            username,
            password,
            server: Load::Idle,
            probed: false,
            login: Load::Idle,
            done: false,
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

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                JellyfinClient::public_server_info_at(url, ServerType::Jellyfin).await
            })
            .await;

            this.update(cx, |view, cx| {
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

        self.login = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let mut client = JellyfinClient::new(url, ServerType::Jellyfin)?;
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

        let server_status: gpui::AnyElement = match &self.server {
            Load::Idle => widgets::empty_block(&t("Enter the URL of your Jellyfin server."), theme),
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
                        .child(t_fmt("Jellyfin {version}", &[("version", &info.version)])),
                )
                .into_any_element(),
        };

        let mut form = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(420.0))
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
