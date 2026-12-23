use super::*;
use gpui::StyledImage as _;

/// The playlist page. Its header/tabs and the 470 px sidebar column are owned by
/// the parent; this element only fills that column with the scrollable episode
/// cards used by the GTK player.
pub(super) fn playlist_sidebar(
    view: &PlayerView, cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let theme = view.theme;

    let mut list = div()
        .id("player-playlist-list")
        .flex()
        .flex_col()
        .size_full()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .px(px(20.0))
        .pt(px(14.0))
        .pb(px(24.0))
        .gap(px(30.0));

    if view.playlist.is_empty() {
        list = list.child(
            div()
                .w_full()
                .py(px(24.0))
                .text_size(px(13.0))
                .text_color(theme.text_muted)
                .child(t("Nothing queued")),
        );
    }

    let selectable = view.playlist_select.is_some();
    for (index, entry) in view.playlist.iter().enumerate() {
        let current = index == view.playlist_index;
        let title = entry.title.clone();
        let thumbnail = entry.thumbnail.clone();
        let overview = entry.overview.clone().filter(|text| !text.is_empty());
        let date = entry.date.clone().filter(|text| !text.is_empty());
        let duration = entry
            .duration
            .filter(|duration| *duration > 0.0)
            .map(|duration| tsukimi_core::models::format_seconds(duration as i64));

        let artwork = div()
            .w(px(270.0))
            .h(px(152.0))
            .max_w(px(270.0))
            .flex_1()
            .flex_shrink_1()
            .rounded(px(9.0))
            .overflow_hidden()
            .bg(hsla(0.0, 0.0, 1.0, 0.06))
            .when_some(thumbnail, |artwork, url| {
                artwork.child(
                    gpui::img(url)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover),
                )
            });

        let metadata = match (date, duration) {
            (Some(date), Some(duration)) => Some(format!("{date}  {duration}")),
            (Some(date), None) => Some(date),
            (None, Some(duration)) => Some(duration),
            (None, None) => None,
        };

        let details = div()
            .flex()
            .flex_col()
            .justify_center()
            .flex_1()
            .min_w(px(0.0))
            .gap(px(7.0))
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(SharedString::from(title)),
            )
            .when_some(metadata, |details, metadata| {
                details.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.text_muted)
                        .child(SharedString::from(metadata)),
                )
            });

        let mut card = div()
            .id(SharedString::from(format!("playlist-row:{index}")))
            .flex()
            .flex_col()
            .w_full()
            .gap(px(20.0))
            .rounded(px(10.0))
            .when(current, |card| {
                card.p(px(10.0)).bg(hsla(0.0, 0.0, 1.0, 0.105))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .gap(px(14.0))
                    .child(artwork)
                    .child(details),
            )
            .when_some(overview, |card, overview| {
                card.child(
                    div()
                        .w_full()
                        .text_size(px(13.0))
                        .line_height(gpui::relative(1.45))
                        .text_color(theme.text_muted)
                        .child(SharedString::from(overview)),
                )
            });

        if selectable {
            card = card
                .cursor_pointer()
                .hover(move |style| style.bg(hsla(0.0, 0.0, 1.0, 0.08)))
                .on_click(cx.listener(move |view, event: &gpui::ClickEvent, _, cx| {
                    if event.click_count() >= 2 {
                        view.activate_playlist(index, cx);
                        cx.notify();
                    }
                }));
        }

        list = list.child(card);
    }

    div()
        .id("player-playlist")
        .size_full()
        .min_h(px(0.0))
        .child(list)
}
