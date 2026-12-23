//! The minimised player: what playback looks like while the user is browsing.
//!
//! # Why this exists
//!
//! The first version mounted the full [`PlayerView`] — picture, danmaku layer and
//! overlay controls — into an 84 px strip under the content area. A video surface
//! scaled into a strip is unreadable, and the overlay's control row is wider than
//! the strip it was drawn in, so the bar was a cropped player rather than a
//! player. Playback is either the thing you are watching or a row of controls you
//! are ignoring while you browse; this view is the second.
//!
//! The stream itself is untouched by the switch. [`PlayerChrome`] decides which
//! of the two views the window mounts, so minimising never stops, restarts or
//! reopens anything — it only changes what is on screen.
//!
//! # Where its state comes from
//!
//! [`snapshot_from`] reads mpv *properties* and never touches the event queue,
//! which is what makes it safe to poll here while [`PlayerView`] owns the event
//! fold: two consumers draining one queue would each see half of every event.
//! The poll runs at 4 Hz and repaints only when the snapshot actually changed, so
//! a minimised player costs a handful of property reads per second and no frames —
//! [`PlayerView`] stops pumping the renderer while it is not mounted. The reads
//! themselves run on the background executor, not the UI thread: `snapshot_from`
//! is several blocking command-thread round-trips and used to stall a tick.

use std::{
    sync::{
        Arc,
        Mutex,
        atomic::{
            AtomicBool,
            AtomicU64,
            Ordering,
        },
    },
    time::Duration,
};

use gpui::{
    App,
    Context,
    InteractiveElement as _,
    IntoElement,
    ParentElement as _,
    Render,
    SharedString,
    StatefulInteractiveElement as _,
    Styled as _,
    Window,
    div,
    hsla,
    prelude::FluentBuilder as _,
    px,
};
use tsukimi_core::models::format_seconds;
use tsukimi_mpv::MpvPlayer;
use tsukimi_platform::i18n::t;

use crate::{
    library::shell_icons::{
        Icon,
        icon,
    },
    media::{
        player::PollGate,
        service::{
            PlayerChrome,
            request_stop,
        },
        transport::{
            PlayerState,
            snapshot_from,
        },
    },
    theme::{
        RADIUS_SMALL_BUTTON,
        Theme,
    },
};

/// How often the bar re-reads mpv's properties.
///
/// A quarter of a second: fast enough that the playhead does not visibly jump and
/// the time label reads as a clock, slow enough that the property round-trips stay
/// far away from the full player's frame sampling. The reads happen on a
/// background thread, so the interval is not a UI stall budget.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Size of the bar's icon buttons.
const BUTTON_SIZE: f32 = 32.0;

/// The music bar's cover art is a square this size; GTK's `PlayerToolbarBox`
/// asked for 80 px and the shell's bar is 64 px tall, so the cover is inset to
/// fit with the bar's own padding.
const COVER_SIZE: f32 = 44.0;

/// What "previous"/"next" do in the bar.
///
/// A pair of callbacks rather than indices: the queue belongs to the audio page
/// ([`crate::media::NowPlaying`]) or whoever owns the item, and a bar that
/// re-implemented queue movement would be a second source of truth for it.
type NavCallback = Arc<dyn Fn(&mut App)>;

/// The minimised player bar.
pub struct MiniPlayer {
    /// `None` when the player could not start; the bar then shows the reason.
    player: Option<Arc<MpvPlayer>>,
    /// The track label. `None` for a failed start, which has no track.
    title: Option<String>,
    /// The dimmed second line: the artist, or the album.
    subtitle: Option<String>,
    theme: Theme,
    state: PlayerState,
    /// Previous/next handlers, absent until a queue supplies them.
    prev: Option<NavCallback>,
    next: Option<NavCallback>,
    /// The progress bar's rectangle, for click-to-seek.
    progress_bounds: gpui::Bounds<gpui::Pixels>,
    /// Reads `snapshot_from` off the UI thread; see [`SnapshotProbe`].
    probe: Arc<SnapshotProbe>,
    /// One polling loop per bar, however often it is started.
    poll_gate: PollGate,
    _theme_watch: Option<gpui::Subscription>,
}

/// Reads [`snapshot_from`] on a background thread.
///
/// The poll used to call it directly every 250 ms on the UI thread, and it is
/// five to seven blocking command-thread round-trips. A running read is not
/// cancelled; it reports to `output`, and the next tick applies it. The
/// generation makes a read that started before a command this bar issued itself
/// unable to overwrite the newer snapshot.
struct SnapshotProbe {
    generation: AtomicU64,
    in_flight: AtomicBool,
    output: Mutex<Option<(u64, PlayerState)>>,
}

impl SnapshotProbe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            generation: AtomicU64::new(0),
            in_flight: AtomicBool::new(false),
            output: Mutex::new(None),
        })
    }

    /// Drops a read started before the state was refreshed synchronously.
    fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut slot) = self.output.lock() {
            *slot = None;
        }
    }

    fn try_acquire(self: &Arc<Self>) -> Option<SnapshotGuard> {
        self.in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| SnapshotGuard(Arc::clone(self)))
    }

    fn run(&self, player: &MpvPlayer, generation: u64) {
        let state = snapshot_from(player);
        if let Ok(mut slot) = self.output.lock() {
            *slot = Some((generation, state));
        }
    }

    fn take(&self) -> Option<PlayerState> {
        let (generation, state) = self.output.lock().ok().and_then(|mut slot| slot.take())?;
        (generation == self.generation.load(Ordering::Acquire)).then_some(state)
    }
}

/// Releases the probe's right to run when its task ends, panic included.
struct SnapshotGuard(Arc<SnapshotProbe>);

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        self.0.in_flight.store(false, Ordering::Release);
    }
}

impl MiniPlayer {
    /// Builds a bar over a live core and starts polling it.
    pub fn new(
        player: Arc<MpvPlayer>, title: impl Into<String>, theme: Theme, cx: &mut Context<Self>,
    ) -> Self {
        let state = snapshot_from(&player);
        let view = Self {
            player: Some(player),
            title: Some(title.into()),
            subtitle: None,
            theme,
            state,
            prev: None,
            next: None,
            progress_bounds: gpui::Bounds::default(),
            probe: SnapshotProbe::new(),
            poll_gate: PollGate::default(),
            _theme_watch: None,
        };
        view.start_polling(cx);
        view
    }

    /// A bar with no player, reporting why playback could not start.
    ///
    /// Deliberately not polled: there is no core to ask, and a bar that keeps
    /// re-reading a dead player's properties would only report the same failure
    /// forever.
    pub fn failed(message: impl Into<String>, theme: Theme) -> Self {
        let state = PlayerState {
            error: Some(message.into()),
            loading: false,
            ..PlayerState::default()
        };
        Self {
            player: None,
            title: None,
            subtitle: None,
            theme,
            state,
            prev: None,
            next: None,
            progress_bounds: gpui::Bounds::default(),
            probe: SnapshotProbe::new(),
            poll_gate: PollGate::default(),
            _theme_watch: None,
        }
    }

    pub fn state(&self) -> &PlayerState {
        &self.state
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The dimmed second line of the bar, as `PlayerToolbarBox`'s artist label.
    pub fn set_subtitle(&mut self, subtitle: impl Into<String>) {
        self.subtitle = Some(subtitle.into());
    }

    pub fn subtitle(&self) -> Option<&str> {
        self.subtitle.as_deref()
    }

    /// Installs the queue's previous/next handlers.
    pub fn set_nav(
        &mut self, prev: impl Fn(&mut App) + 'static, next: impl Fn(&mut App) + 'static,
    ) {
        self.prev = Some(Arc::new(prev));
        self.next = Some(Arc::new(next));
    }

    /// Whether this bar is reporting a failure rather than playing.
    pub fn is_failed(&self) -> bool {
        self.player.is_none()
    }

    /// Re-reads mpv's properties into the bar's state.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(player) = self.player.clone() else {
            return;
        };
        self.state = snapshot_from(&player);
        // A background read that started before this command still holds the old
        // state; it must not land on top of what is now correct.
        self.probe.invalidate();
        cx.notify();
    }

    /// Pauses or resumes, then re-reads the state so the button cannot disagree
    /// with mpv about what happened.
    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let result = if self.state.paused {
            player.resume()
        } else {
            player.pause()
        };
        if let Err(error) = result {
            tracing::warn!(target: "tsukimi::media", %error, "could not change pause state");
        }
        self.refresh(cx);
    }

    /// Polls the core for as long as the bar lives.
    ///
    /// Skipped entirely while the full player is mounted: that view owns the
    /// state then, and two views repainting from the same core would fight over
    /// which one the user is looking at.
    fn start_polling(&self, cx: &mut Context<Self>) {
        if !self.poll_gate.try_start() {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;

                let alive = this
                    .update(cx, |view, cx| {
                        if PlayerChrome::is_expanded(cx) {
                            // The full view drives the core; a read here would be
                            // a second consumer of the same properties.
                            return;
                        }
                        // Apply a finished read, then ask for the next one. Both
                        // are cheap here; the mpv round-trips happen in the task
                        // the second call starts.
                        if let Some(next) = view.probe.take()
                            && view.state != next
                        {
                            view.state = next;
                            cx.notify();
                        }
                        view.start_snapshot(cx);
                    })
                    .is_ok();

                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Starts one background snapshot, unless one is already running.
    fn start_snapshot(&self, cx: &mut Context<Self>) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let Some(guard) = self.probe.try_acquire() else {
            return;
        };
        let probe = Arc::clone(&self.probe);
        let generation = probe.generation.load(Ordering::Acquire);
        cx.background_executor()
            .spawn(async move {
                let _guard = guard;
                probe.run(&player, generation);
            })
            .detach();
    }

    /// A square icon button.
    ///
    /// The icon is drawn, the label is what a screen reader and a tooltip would
    /// say: GPUI has no `title`, so the label rides along as an aria description
    /// rather than as visible text.
    fn icon_button(
        key: &'static str, kind: Icon, label: impl Into<SharedString>, theme: Theme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(key)
            .flex()
            .items_center()
            .justify_center()
            .size(px(BUTTON_SIZE))
            .flex_shrink_0()
            .rounded(px(RADIUS_SMALL_BUTTON))
            .cursor_pointer()
            .hover({
                let hover = theme.surface_hover;
                move |style| style.bg(hover)
            })
            .on_click(on_click)
            .aria_label(label.into())
            .child(icon(kind, 16.0, theme.text))
    }

    /// The failure row: why playback did not start, and the only action that
    /// makes sense — dismiss it.
    fn render_failure(&self, message: String, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id("mini-player-failed")
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .h_full()
            .px_3()
            .child(icon(Icon::Warning, 18.0, theme.warning))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_sm()
                    .text_color(theme.text)
                    .child(message),
            )
            .child(Self::icon_button(
                "mini-close",
                Icon::Close,
                t("Close"),
                theme,
                cx.listener(|_, _, _, cx| request_stop(cx)),
            ))
    }

    /// The playing row, laid out like GTK's `PlayerToolbarBox`: cover and labels
    /// on the left, the transport over a full progress scale in the middle, and
    /// the two view controls on the right.
    ///
    /// The bar is 64 px tall (the shell sizes it), so the cover is inset to 44 px
    /// and the queue buttons are smaller than the page's. Nothing here is a
    /// second player: pressing play calls the same core the full view drives.
    fn render_playing(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let paused = self.state.paused;
        let progress = self.state.progress() as f32;
        let volume = if self.state.muted {
            0.0
        } else {
            self.state.volume
        };

        // The cover: the item's artwork is not part of this view's state (the
        // library owns images), so the accent-tinted initial stands in, the same
        // way the shell's brand mark does. A stream with no title gets a note
        // instead of a stray glyph character, which may not be in any installed
        // font.
        let initial = self
            .title
            .as_ref()
            .and_then(|title| title.chars().next())
            .map(|first| first.to_uppercase().to_string());

        let cover = div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(COVER_SIZE))
            .flex_shrink_0()
            .rounded(px(8.0))
            .bg(theme.accent)
            .text_lg()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(theme.on_accent);
        let cover = match initial {
            Some(initial) => cover.child(SharedString::from(initial)),
            None => cover.child(icon(Icon::Music, 20.0, theme.on_accent)),
        };

        let mut labels = div()
            .flex()
            .flex_col()
            .justify_center()
            .flex_shrink_0()
            .max_w(px(200.0))
            .min_w(px(0.0))
            .child(
                div()
                    .truncate()
                    .text_sm()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.text)
                    .child(
                        self.title
                            .clone()
                            .map(SharedString::from)
                            .unwrap_or_else(|| SharedString::from(t("Playing"))),
                    ),
            );
        if let Some(subtitle) = self.subtitle.clone() {
            labels = labels.child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(subtitle)),
            );
        }

        // Transport: previous, play/pause, next — GTK's three-button cluster.
        let has_nav = self.prev.is_some() && self.next.is_some();
        let mut buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_3()
            .flex_shrink_0();

        if has_nav {
            let prev = self.prev.clone().expect("checked above");
            buttons = buttons.child(Self::icon_button(
                "mini-prev",
                Icon::Previous,
                t("Previous"),
                theme,
                cx.listener(move |_, _, _, cx| prev(cx)),
            ));
        }
        buttons = buttons.child(Self::icon_button(
            "mini-play-pause",
            if paused { Icon::Play } else { Icon::Pause },
            if paused { t("Play") } else { t("Pause") },
            theme,
            cx.listener(|view, _, _, cx| view.toggle_pause(cx)),
        ));
        if has_nav {
            let next = self.next.clone().expect("checked above");
            buttons = buttons.child(Self::icon_button(
                "mini-next",
                Icon::Next,
                t("Next"),
                theme,
                cx.listener(move |_, _, _, cx| next(cx)),
            ));
        }

        // The progress scale with its two time labels, as `scale_and_timer`.
        let (position, duration) = self.time_labels();
        let this = cx.weak_entity();
        let seekable = self.state.seekable && self.state.duration.is_some();
        let mut track = div()
            .relative()
            .w_full()
            .h(px(3.0))
            .rounded_full()
            .bg(hsla(0.0, 0.0, 1.0, 0.16));
        if progress > 0.0 {
            track = track.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(gpui::relative(progress))
                    .rounded_full()
                    .bg(theme.accent),
            );
        }

        let timer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_1()
            .min_w(px(80.0))
            .child(
                div()
                    .flex_shrink_0()
                    .font_family("monospace")
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(position)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(14.0))
                    .flex()
                    .items_center()
                    // Measured so a press maps to a fraction of the scale rather
                    // than to a guess about where the bar was laid out.
                    .on_children_prepainted(
                        move |bounds: Vec<gpui::Bounds<gpui::Pixels>>, _, cx| {
                            let Some(bounds) = bounds.first().copied() else {
                                return;
                            };
                            this.update(cx, |view, _| view.progress_bounds = bounds)
                                .ok();
                        },
                    )
                    .child(
                        div()
                            .w_full()
                            .when(seekable, |bar| {
                                bar.cursor_pointer().on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                                        view.seek_to_pointer(event.position);
                                        cx.notify();
                                    }),
                                )
                            })
                            .child(track),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_family("monospace")
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(duration)),
            );

        div()
            .id("mini-player")
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .h_full()
            .px_3()
            .child(cover)
            .child(labels)
            .child(div().flex_1().min_w(px(8.0)))
            // The transport and the timer are one column in GTK (buttons above the
            // scale); the 64 px bar has the room to sit them side by side instead,
            // which keeps the labels from being pushed off.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(buttons)
                    .child(timer),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(theme.text_tertiary)
                    // The volume level, as `PlayerToolbarBox`'s end cluster showed
                    // a volume button: no popover in a 64 px strip, so the number
                    // is the readout.
                    .child(SharedString::from(format!("{volume:.0}"))),
            )
            .child(Self::icon_button(
                "mini-expand",
                Icon::Fullscreen,
                t("Expand"),
                theme,
                cx.listener(|_, _, _, cx| PlayerChrome::set_expanded(true, cx)),
            ))
            .child(Self::icon_button(
                "mini-close",
                Icon::Close,
                t("Close"),
                theme,
                cx.listener(|_, _, _, cx| request_stop(cx)),
            ))
    }

    /// The `current / total` pair, as `format_seconds` renders it everywhere else.
    fn time_labels(&self) -> (String, String) {
        let position = format_seconds(self.state.position as i64);
        let duration = self
            .state
            .duration
            .map(|duration| format_seconds(duration as i64))
            .unwrap_or_else(|| "0:00".to_string());
        (position, duration)
    }

    /// Seeks to the fraction of the scale the pointer is over.
    fn seek_to_pointer(&mut self, position: gpui::Point<gpui::Pixels>) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let Some(duration) = self.state.duration.filter(|duration| *duration > 0.0) else {
            return;
        };
        let width = f32::from(self.progress_bounds.size.width);
        if width <= 0.0 {
            return;
        }
        let offset = f32::from(position.x - self.progress_bounds.origin.x);
        let fraction = f64::from((offset / width).clamp(0.0, 1.0));
        let target = duration * fraction;
        if let Err(error) = player.seek(target) {
            tracing::warn!(target: "tsukimi::media", %error, "could not seek from the bar");
            return;
        }
        self.state.position = target;
    }
}

impl Render for MiniPlayer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe(cx, |view, theme| view.theme = *theme));
        }
        match self.state.error.clone() {
            Some(message) if self.player.is_none() => {
                self.render_failure(message, cx).into_any_element()
            }
            _ => self.render_playing(cx).into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;

    #[test]
    fn a_failed_bar_reports_the_reason_and_owns_no_core() {
        let bar = MiniPlayer::failed(
            "mpv initialisation failed: test",
            Theme::for_mode(Mode::Dark),
        );
        assert!(bar.is_failed());
        assert_eq!(bar.title(), None);
        assert_eq!(
            bar.state().error.as_deref(),
            Some("mpv initialisation failed: test")
        );
        assert!(!bar.state().loading, "a failure is not still loading");
    }

    /// Both rows paint.
    ///
    /// A bar that panics on its first frame is a bar that takes the window down
    /// with it, and neither row is reachable from a test that only inspects
    /// state: the failure row in particular has no other caller than a stream
    /// that could not start, which is exactly the case nobody exercises by hand.
    #[gpui::test]
    fn both_rows_paint(cx: &mut gpui::TestAppContext) {
        use gpui::{
            AppContext as _,
            ParentElement as _,
            Render,
            Styled as _,
            VisualTestContext,
            div,
            px,
        };

        /// A host that gives the bar the size the window gives it.
        struct Host {
            bar: gpui::Entity<MiniPlayer>,
        }

        impl Render for Host {
            fn render(
                &mut self, _window: &mut Window, _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                // The window supplies the bar's surface; without a background
                // here a text-only row paints no quads at all and the assertion
                // below would be measuring the host rather than the bar.
                div()
                    .w(px(900.0))
                    .h(px(64.0))
                    .bg(gpui::rgb(0x222226))
                    .child(self.bar.clone())
            }
        }

        fn paints(cx: &mut gpui::TestAppContext, bar: gpui::Entity<MiniPlayer>) -> usize {
            let window = cx.add_window(|_, _cx| Host { bar });
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            visual.run_until_parked();
            visual.update(|window, cx| {
                window.refresh();
                cx.refresh_windows();
                window.painted_quads().len()
            })
        }

        let theme = Theme::for_mode(Mode::Dark);

        let failed =
            cx.update(|cx| cx.new(|_cx| MiniPlayer::failed("the stream was never loaded", theme)));
        assert!(paints(cx, failed) > 0, "the failure row must paint");

        // A live core, so the playing row has a state with a duration behind it.
        let settings = tsukimi_core::settings::Settings::default();
        let options = crate::media::options::PlayerOptions::from_settings(
            &settings.video,
            &settings.subtitle,
            true,
        );
        let player = Arc::new(MpvPlayer::new(options.mpv).expect("a core starts"));
        let playing = cx.update(|cx| cx.new(|cx| MiniPlayer::new(player, "Test Movie", theme, cx)));
        assert!(paints(cx, playing) > 0, "the playing row must paint");
    }
}
