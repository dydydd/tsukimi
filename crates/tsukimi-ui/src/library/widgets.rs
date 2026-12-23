//! The pieces every browsing screen draws: poster cards, list rows, rail
//! headers, and the four states (loading, empty, error, content).
//!
//! Ported from `tu_item`/`eu_item`/`song_widget` in the GTK tree, minus the
//! custom paintables. Cards here are plain elements; the only stateful part is
//! the rail's scroll handle.

use std::{
    collections::{
        HashMap,
        hash_map::DefaultHasher,
    },
    hash::{
        Hash,
        Hasher,
    },
    sync::{
        Arc,
        Mutex,
        OnceLock,
    },
};

use gpui::{
    AnyElement,
    App,
    Background,
    BoxShadow,
    Div,
    FontWeight,
    IntoElement,
    ObjectFit,
    Pixels,
    SharedString,
    Stateful,
    Styled,
    StyledImage as _,
    div,
    prelude::*,
    px,
    relative,
};
use tsukimi_core::{
    client::{
        ImageOptions,
        ImageSource,
        JellyfinClient,
        image_type,
    },
    models::MediaItem,
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use super::{
    data::Session,
    nav::Nav,
    router::Route,
};
use crate::{
    library::shell_icons::{
        Icon,
        icon,
    },
    theme::{
        RADIUS_CARD,
        RADIUS_SMALL_BUTTON,
        SPACE_1,
        SPACE_2,
        SPACE_3,
        SPACE_5,
        SPACE_6,
        SPACE_10,
        Theme,
        tokens,
    },
};

/// Gap between cards in a horizontal rail.
///
/// The arrows, the virtualised window and the flex layout all read this one
/// value: a button step that disagrees with the painted gap lands between two
/// cards and makes the rail look like it skipped an item.
pub(crate) const RAIL_GAP: f32 = SPACE_5;
/// One extra card on each side of the viewport. This is what keeps a fast wheel
/// scroll from exposing a blank strip before the next frame computes a new
/// window; it is deliberately small because every extra card decodes an image.
pub(crate) const HORIZONTAL_OVERSCAN: usize = 1;
/// A viewport narrower than this is treated as "not measured yet".
const UNMEASURED_VIEWPORT: f32 = 0.5;

/// The width to lay a horizontal row out from when its scroll handle has not
/// been measured yet.
///
/// `estimated` comes from the window viewport and the shell chrome, so the very
/// first frame builds about one screenful of cards instead of a fixed twenty.
/// One whole stride is added when the row may have been resized since the
/// handle was measured (or when it was never measured at all); the next frame
/// trims it to the real width.
pub(crate) fn row_viewport(
    handle: &gpui::ScrollHandle, estimated: f32, card_width: f32, gap: f32,
) -> f32 {
    let measured = f32::from(handle.bounds().size.width);
    let estimate = if estimated.is_finite() {
        estimated.max(0.0)
    } else {
        0.0
    };
    viewport_with_resize_slack(measured, estimate, (card_width + gap).max(0.0))
}

/// Chooses the row width for this frame, adding one card when `estimate` has
/// outrun the stale measured width.
///
/// `track_scroll` reports new bounds one frame after a resize. Without slack the
/// first frame at the new width would paint blank space where the extra width
/// is. At rest the measured width wins, so steady-state scrolling does not pay
/// for an extra card.
fn viewport_with_resize_slack(measured: f32, estimate: f32, stride: f32) -> f32 {
    if measured < UNMEASURED_VIEWPORT || estimate > measured + UNMEASURED_VIEWPORT {
        return estimate + stride;
    }
    measured
}

/// The caption under a poster has the same height whether or not the server sent
/// a second line. A row of cards must not step up and down because one item has a
/// year and its neighbour does not.
const CARD_CAPTION_HEIGHT: f32 = SPACE_10 + SPACE_1;
/// Gap between the artwork and its caption, on the §2.3 spacing scale.
const CARD_CAPTION_GAP: f32 = SPACE_2;
/// DESIGN.md §2.5's hairline separates dark artwork from the near-black page.
/// `tokens::wash` is the palette's translucent-white helper; 15/255 is ≈6%.
const ARTWORK_HAIRLINE_ALPHA: u8 = 15;
/// The artwork hover scale from the redesign brief. The card frame stays put, so
/// neighbours never move; only the image inside its clipped box grows.
const ARTWORK_HOVER_SCALE: f32 = 1.03;

/// A card's shape. Jellyfin libraries mix aspect ratios, and the legacy card
/// picked one per collection type; the same rule is applied here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardShape {
    /// 2:3 film poster.
    Portrait,
    /// 16:9 episode/backdrop still, or a home-video card.
    Backdrop,
    /// Square album art.
    Square,
}

impl CardShape {
    /// Poster width for a given card width.
    fn height(self, width: Pixels) -> Pixels {
        match self {
            CardShape::Portrait => width * 1.5,
            CardShape::Backdrop => width * (9.0 / 16.0),
            CardShape::Square => width,
        }
    }

    /// Picks the shape the legacy home rails used for a library.
    ///
    /// `grid` forces portraits: a grid of mixed shapes cannot be virtualised on
    /// a uniform row height.
    pub fn for_collection(collection: Option<&str>, item_type: &str, grid: bool) -> Self {
        if grid {
            return CardShape::Portrait;
        }
        if item_type == "Channel" {
            return CardShape::Portrait;
        }
        match collection {
            Some("movies" | "books" | "tvshows") => CardShape::Portrait,
            Some("music" | "homevideos") => CardShape::Square,
            _ => CardShape::Backdrop,
        }
    }
}

/// The image URL for a card, token in the query because GPUI's `img()` element
/// cannot attach an authorization header to its fetch.
///
/// The resolved URL *template* is cached by account epoch, server URL, user,
/// item id, kind, width and image-tag fingerprint. That matters on every
/// repaint: a grid or rail calls this once per visible card, and rebuilding
/// Jellyfin's fallback chain (which parses and re-encodes a URL several times)
/// was the dominant cost while scrolling. The cached value deliberately carries
/// **no token**; the credential is appended at the end and is never stored
/// here.
pub fn card_image_url(
    session: &Session, item: &MediaItem, kind: &'static str, width: u32,
) -> Option<String> {
    cached_image_url(
        session,
        &item.id,
        kind,
        width,
        image_version(item),
        |client| compute_card_image_url(client, item, kind, width),
    )
}

/// A memoised, token-free image URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedImageUrl {
    /// The server URL, with sizing/tag query but without credentials.
    pub template: String,
    /// Whether the API key must be appended before handing it to `img()`.
    pub token: bool,
}

impl CachedImageUrl {
    fn token(template: String) -> Self {
        Self {
            template,
            token: true,
        }
    }

    fn public(template: String) -> Self {
        Self {
            template,
            token: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ImageKey {
    epoch: u64,
    /// The complete server URL, without credentials. Two sessions can share an
    /// epoch and an item id; only this distinguishes their URLs.
    server: String,
    /// The signed-in user. Image tags are per item, but a library can be
    /// visible to one user and not another, so the user is part of the scope.
    user: String,
    owner: String,
    kind: &'static str,
    width: u32,
    /// A fingerprint of the item's image metadata. A changed tag must not keep
    /// serving the previous image from the cache.
    version: u64,
}

/// Enough URLs for a large library without letting a long session grow without
/// bound. Clearing wholesale is cheap and only loses a repaint's worth of work.
const IMAGE_CACHE_MAX: usize = 4096;

fn image_cache() -> &'static Mutex<HashMap<ImageKey, Option<CachedImageUrl>>> {
    static CACHE: OnceLock<Mutex<HashMap<ImageKey, Option<CachedImageUrl>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The one image-template cache.
///
/// The key must carry everything that can change the answer: the cache is
/// process-global while sessions and their epochs are not, so `epoch` alone let
/// two servers with the same media id read each other's URL. `version` is the
/// item's image-tag fingerprint, so a retagged image is a new entry.
fn cached_image_url(
    session: &Session, owner: &str, kind: &'static str, width: u32, version: u64,
    compute: impl FnOnce(&JellyfinClient) -> Option<CachedImageUrl>,
) -> Option<String> {
    let client = session.client()?;
    let key = ImageKey {
        epoch: session.cache().epoch(),
        server: cache_server(&client),
        user: client.user_id().to_owned(),
        owner: owner.to_owned(),
        kind,
        width,
        version,
    };

    let cached = image_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).cloned());
    let value = match cached {
        Some(value) => value,
        None => {
            let value = compute(&client);
            if let Ok(mut cache) = image_cache().lock() {
                if cache.len() >= IMAGE_CACHE_MAX {
                    cache.clear();
                }
                cache.insert(key, value.clone());
            }
            value
        }
    }?;

    Some(if value.token {
        authorize_image_url(&client, &value.template)
    } else {
        value.template
    })
}

/// The cache's namespace for a server: the complete URL, with every credential
/// stripped. A query string is the one place an account token can hide in a
/// server URL, so it never reaches the key either.
fn cache_server(client: &JellyfinClient) -> String {
    let server = client.server();
    if server.query().is_none()
        && server.fragment().is_none()
        && server.username().is_empty()
        && server.password().is_none()
    {
        return server.as_str().to_owned();
    }

    let mut sanitised = server.clone();
    sanitised.set_query(None);
    sanitised.set_fragment(None);
    let _ = sanitised.set_username("");
    let _ = sanitised.set_password(None);
    sanitised.to_string()
}

/// A stable-in-one-process fingerprint of the image metadata a card URL is
/// derived from. Hashing the fields is far cheaper than rebuilding a Jellyfin
/// URL, and any tag change produces a new cache entry.
fn image_version(item: &MediaItem) -> u64 {
    let mut hasher = DefaultHasher::new();
    item.id.hash(&mut hasher);
    item.image_url.hash(&mut hasher);
    item.primary_image_item_id.hash(&mut hasher);
    item.primary_image_tag.hash(&mut hasher);
    item.parent_primary_image_item_id.hash(&mut hasher);
    item.parent_primary_image_tag.hash(&mut hasher);
    item.series_id.hash(&mut hasher);
    item.series_primary_image_tag.hash(&mut hasher);
    item.series_thumb_image_tag.hash(&mut hasher);
    item.album_id.hash(&mut hasher);
    item.album_primary_image_tag.hash(&mut hasher);
    item.parent_thumb_item_id.hash(&mut hasher);
    item.parent_thumb_image_tag.hash(&mut hasher);
    item.parent_logo_item_id.hash(&mut hasher);
    item.parent_logo_image_tag.hash(&mut hasher);
    item.parent_backdrop_item_id.hash(&mut hasher);
    item.parent_backdrop_image_tags.hash(&mut hasher);
    item.backdrop_image_tags.hash(&mut hasher);
    if let Some(tags) = &item.image_tags {
        tags.primary.hash(&mut hasher);
        tags.thumb.hash(&mut hasher);
        tags.banner.hash(&mut hasher);
        tags.logo.hash(&mut hasher);
    }
    hasher.finish()
}

/// Appends the account's API key to a token-free image URL.
///
/// Tokens are hex in practice, so the common path copies the string once. The
/// fallback escapes characters that would otherwise split the query; doing that
/// without a `url::Url` parse keeps this off the per-frame hot path.
fn authorize_image_url(client: &JellyfinClient, template: &str) -> String {
    let token = client.access_token();
    if token.is_empty() {
        return template.to_owned();
    }
    let key = if client.is_jellyfin() {
        "ApiKey"
    } else {
        "api_key"
    };
    let separator = if template.contains('?') { '&' } else { '?' };
    let mut out = String::with_capacity(template.len() + token.len() + key.len() + 2);
    out.push_str(template);
    out.push(separator);
    out.push_str(key);
    out.push('=');
    for byte in token.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// A token-bearing image for a caller that already knows the exact source.
///
/// Used by the detail page's cast strip, which would otherwise rebuild the same
/// person URL for every repaint.
pub fn cached_token_image_url(
    session: &Session, owner: &str, kind: &'static str, width: u32,
    compute: impl FnOnce(&JellyfinClient) -> Option<String>,
) -> Option<String> {
    cached_image_url(session, owner, kind, width, 0, |client| {
        compute(client).map(CachedImageUrl::token)
    })
}

fn compute_card_image_url(
    client: &JellyfinClient, item: &MediaItem, kind: &'static str, width: u32,
) -> Option<CachedImageUrl> {
    // Server-provided absolute URLs (e.g. danmaku catalogue covers) take
    // precedence, matching the legacy item painter. They are public/absolute and
    // are handed over verbatim, without our token.
    if let Some(url) = item
        .image_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        if url.starts_with("http://") || url.starts_with("https://") {
            return Some(CachedImageUrl::public(url.to_string()));
        }
        if let Ok(url) = client.resolve_url(url) {
            return Some(CachedImageUrl::token(url.to_string()));
        }
    }

    let options = ImageOptions {
        max_width: Some(width),
        max_height: None,
        quality: 90,
    };
    let tagged = |owner: &str, kind: &'static str, tag: Option<&str>| -> Option<CachedImageUrl> {
        let owner = owner.trim();
        let tag = tag.map(str::trim).filter(|tag| !tag.is_empty())?;
        if owner.is_empty() {
            return None;
        }
        let source = if kind == image_type::BACKDROP {
            ImageSource::backdrop(owner.to_string(), None)
        } else {
            ImageSource::Item {
                item_id: owner.to_string(),
                kind,
                index: None,
            }
        };
        client
            .image_url(&source, &options, Some(tag))
            .ok()
            .map(CachedImageUrl::token)
    };
    fn first_backdrop(tags: Option<&Vec<String>>) -> Option<&str> {
        tags.and_then(|tags| tags.iter().find(|tag| !tag.trim().is_empty()))
            .map(String::as_str)
    }

    if kind == image_type::PRIMARY {
        let own_tag = item
            .image_tags
            .as_ref()
            .and_then(|tags| tags.primary.as_deref())
            .or(item.primary_image_tag.as_deref());
        if let Some(url) = tagged(
            item.primary_image_item_id.as_deref().unwrap_or(&item.id),
            image_type::PRIMARY,
            own_tag,
        ) {
            return Some(url);
        }
        if let Some(url) = tagged(
            item.parent_primary_image_item_id
                .as_deref()
                .or(item.series_id.as_deref())
                .unwrap_or(&item.id),
            image_type::PRIMARY,
            item.parent_primary_image_tag.as_deref(),
        ) {
            return Some(url);
        }
        if let Some(url) = tagged(
            item.series_id.as_deref().unwrap_or(&item.id),
            image_type::PRIMARY,
            item.series_primary_image_tag.as_deref(),
        ) {
            return Some(url);
        }
        if let Some(url) = tagged(
            item.album_id.as_deref().unwrap_or(&item.id),
            image_type::PRIMARY,
            item.album_primary_image_tag.as_deref(),
        ) {
            return Some(url);
        }
        // An episode/season with no poster of its own can still borrow its
        // parent's backdrop, which is what the legacy card did.
        if let Some(url) = tagged(
            item.parent_backdrop_item_id.as_deref().unwrap_or(&item.id),
            image_type::BACKDROP,
            first_backdrop(item.parent_backdrop_image_tags.as_ref()),
        ) {
            return Some(url);
        }
        return tagged(
            &item.id,
            image_type::BACKDROP,
            first_backdrop(item.backdrop_image_tags.as_ref()),
        );
    }

    if kind == image_type::THUMB {
        let own_tag = item
            .image_tags
            .as_ref()
            .and_then(|tags| tags.thumb.as_deref());
        if let Some(url) = tagged(&item.id, image_type::THUMB, own_tag) {
            return Some(url);
        }
        if let Some(url) = tagged(
            item.series_id.as_deref().unwrap_or(&item.id),
            image_type::THUMB,
            item.series_thumb_image_tag.as_deref(),
        ) {
            return Some(url);
        }
        if let Some(url) = tagged(
            item.parent_thumb_item_id.as_deref().unwrap_or(&item.id),
            image_type::THUMB,
            item.parent_thumb_image_tag.as_deref(),
        ) {
            return Some(url);
        }
        if let Some(url) = tagged(
            &item.id,
            image_type::BACKDROP,
            first_backdrop(item.backdrop_image_tags.as_ref()),
        ) {
            return Some(url);
        }
        if let Some(url) = tagged(
            item.parent_backdrop_item_id.as_deref().unwrap_or(&item.id),
            image_type::BACKDROP,
            first_backdrop(item.parent_backdrop_image_tags.as_ref()),
        ) {
            return Some(url);
        }
        return None;
    }

    if kind == image_type::BACKDROP {
        if let Some(url) = tagged(
            &item.id,
            image_type::BACKDROP,
            first_backdrop(item.backdrop_image_tags.as_ref()),
        ) {
            return Some(url);
        }
        return tagged(
            item.parent_backdrop_item_id.as_deref().unwrap_or(&item.id),
            image_type::BACKDROP,
            first_backdrop(item.parent_backdrop_image_tags.as_ref()),
        );
    }

    // Other image kinds (Logo/Banner) have no fallback chain in the model.
    client
        .item_image_url(item, kind, &options)
        .ok()
        .flatten()
        .map(CachedImageUrl::token)
}

/// The backdrop URL for a hero band, with the token attached.
///
/// `item_image_url` deliberately cannot serve a `Backdrop` (it has no tag
/// fallback for that kind), so this pairs each backdrop tag with the item that
/// owns it: the item's own backdrop first, then its series' — the same fallback
/// the client's own `backdrop_url` performs.
pub fn backdrop_image_url(session: &Session, item: &MediaItem, width: u32) -> Option<String> {
    cached_image_url(
        session,
        &item.id,
        "hero-backdrop",
        width,
        image_version(item),
        |client| {
            let (owner, tag) = match item
                .backdrop_image_tags
                .as_ref()
                .and_then(|tags| tags.first())
                .filter(|tag| !tag.is_empty())
            {
                Some(tag) => (item.id.clone(), tag.clone()),
                None => (
                    item.parent_backdrop_item_id.clone()?,
                    item.parent_backdrop_image_tags
                        .as_ref()?
                        .first()
                        .filter(|tag| !tag.is_empty())?
                        .clone(),
                ),
            };
            let options = ImageOptions {
                max_width: Some(width),
                max_height: None,
                quality: 90,
            };
            client
                .image_url(&ImageSource::backdrop(owner, None), &options, Some(&tag))
                .ok()
                .map(CachedImageUrl::token)
        },
    )
}

/// Whether an item has artwork wide enough to fill a hero band.
pub fn has_backdrop(item: &MediaItem) -> bool {
    let own = item
        .backdrop_image_tags
        .as_ref()
        .is_some_and(|tags| tags.iter().any(|tag| !tag.is_empty()));
    let parent = item.parent_backdrop_item_id.is_some()
        && item
            .parent_backdrop_image_tags
            .as_ref()
            .is_some_and(|tags| tags.iter().any(|tag| !tag.is_empty()));
    own || parent
}

/// The scrim every hero paints over artwork so text stays readable: clear at
/// the top, page background by `end` of the way down.
pub fn bottom_scrim(theme: Theme, start: f32, end: f32) -> Background {
    gpui::linear_gradient(
        180.0,
        gpui::linear_color_stop(theme.background.opacity(0.0), start),
        gpui::linear_color_stop(theme.background.opacity(1.0), end),
    )
}

/// The left-hand half of a hero scrim: page background behind a text column
/// that sits on the left of the artwork, clear by `end` of the way across.
pub fn left_scrim(theme: Theme, from: f32, end: f32) -> Background {
    gpui::linear_gradient(
        90.0,
        gpui::linear_color_stop(theme.background.opacity(from), 0.0),
        gpui::linear_color_stop(theme.background.opacity(0.0), end),
    )
}

/// The soft ambient shadow §2.5 asks for under floating artwork.
pub fn ambient_shadow(theme: Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(12.0), theme.shadow)
            .blur_radius(px(32.0))
            .spread_radius(px(-8.0)),
    ]
}

/// The hairline painted over every image surface.
///
/// It sits *inside* the same 12 px radius as the artwork, so it reads as an edge
/// on the image rather than a second frame around it.
pub(crate) fn artwork_hairline() -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(tokens::wash(ARTWORK_HAIRLINE_ALPHA))
}

/// Renders an image, or a placeholder tile with the item's initials.
///
/// The artwork is clipped once, on the image itself. The surrounding box only
/// hides the overflow introduced by the hover scale; it deliberately has no
/// radius of its own, because that would produce a second, subtly different
/// corner around the image.
pub(crate) fn artwork(
    url: Option<String>, theme: Theme, width: Pixels, height: Pixels, name: &str,
    hover_group: SharedString,
) -> Div {
    let _timer = crate::perf::time("widgets.artwork");
    let mut tile = div()
        .relative()
        .w(width)
        .h(height)
        .flex_none()
        .overflow_hidden()
        .group(hover_group.clone());

    let scale_dx = width * (ARTWORK_HOVER_SCALE - 1.0) / 2.0;
    let scale_dy = height * (ARTWORK_HOVER_SCALE - 1.0) / 2.0;
    let hover_radius = RADIUS_CARD + f32::from(scale_dx.max(scale_dy));

    if let Some(url) = url {
        tile = tile.child(
            gpui::img(url)
                .object_fit(ObjectFit::Cover)
                .absolute()
                .left_0()
                .top_0()
                .w(width)
                .h(height)
                .rounded(px(RADIUS_CARD))
                // The frame does not move. Growing the image inside it gives
                // the same 3% lift without making a grid row reflow.
                .group_hover(hover_group.clone(), move |style| {
                    let left = f32::from(scale_dx);
                    let top = f32::from(scale_dy);
                    let scaled_width = f32::from(width) * ARTWORK_HOVER_SCALE;
                    let scaled_height = f32::from(height) * ARTWORK_HOVER_SCALE;
                    style
                        .left(px(-left))
                        .top(px(-top))
                        .w(px(scaled_width))
                        .h(px(scaled_height))
                        .rounded(px(hover_radius))
                })
                .with_fallback({
                    let initials = initials(name);
                    move || placeholder_tile(initials.clone(), theme, width, height)
                }),
        );
    } else {
        tile = tile.child(placeholder_tile(initials(name), theme, width, height));
    }

    tile.child(artwork_hairline())
}

fn placeholder_tile(text: String, theme: Theme, width: Pixels, height: Pixels) -> AnyElement {
    div()
        .absolute()
        .left_0()
        .top_0()
        .w(width)
        .h(height)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_CARD))
        .overflow_hidden()
        // The placeholder is a surface, not a highlight: no artwork must read as
        // "empty", not as "broken". The initials stay one step below the
        // muted text so they never compete with a neighbouring poster.
        .bg(theme.image_placeholder)
        .text_color(theme.text_tertiary)
        .text_lg()
        .font_weight(FontWeight::MEDIUM)
        .child(text)
        .into_any_element()
}

/// A 2:3 poster with the floating shadow §2.5 asks for.
///
/// Grid cards use [`artwork`] directly and stay flat; the hero and detail poster
/// float above the page, so only those call this wrapper.
pub(crate) fn poster(theme: Theme, name: &str, url: Option<String>, width: Pixels) -> Div {
    let height = width * 1.5;
    div()
        .w(width)
        .h(height)
        .flex_none()
        .shadow(ambient_shadow(theme))
        .child(artwork(
            url,
            theme,
            width,
            height,
            name,
            SharedString::from(format!("poster-{name}")),
        ))
}

/// Height of a portrait card including its fixed two-line caption.
pub(crate) fn portrait_card_height(card_width: f32) -> f32 {
    card_height(CardShape::Portrait, card_width)
}

pub(crate) fn card_height(shape: CardShape, card_width: f32) -> f32 {
    let artwork = f32::from(shape.height(px(card_width)));
    // A landscape card carries its caption inside the artwork, so it has no
    // caption box below it; a poster or square card does, and the box exists even
    // when the second line is empty.
    if shape == CardShape::Backdrop {
        return artwork;
    }
    artwork + CARD_CAPTION_GAP + CARD_CAPTION_HEIGHT
}

/// The slice of a horizontal row that has to be built this frame.
///
/// `start..end` is what gets real cards; `leading` and `trailing` are exact
/// spacer widths that stand in for every card outside the slice. Together they
/// reproduce the full, unvirtualised content width, so the scroll container's
/// maximum offset never changes when the viewport moves and a card's position is
/// always `index * (card_width + gap)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HorizontalWindow {
    pub start: usize,
    pub end: usize,
    pub leading: f32,
    pub trailing: f32,
}

impl HorizontalWindow {
    pub fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }
}

/// Width of the whole row: every card plus the gaps between them.
pub(crate) fn horizontal_content_width(count: usize, card_width: f32, gap: f32) -> f32 {
    if count == 0 {
        return 0.0;
    }
    count as f32 * card_width + count.saturating_sub(1) as f32 * gap
}

/// Computes the cards to build for a horizontally scrolled row.
///
/// `offset_x` uses GPUI's sign: it is zero at the start and negative as the row
/// moves left. `viewport` is the measured width of the scroll container, or a
/// first-frame estimate from [`row_viewport`]. A zero viewport still yields one
/// card plus overscan, so a caller that forgets the estimate gets a narrow row
/// rather than an empty one; the next frame widens it once it is measured.
///
/// The window is clamped to the current maximum offset, which is what makes a
/// width change safe: after a resize the handle's offset may still refer to the
/// old, wider layout, and without the clamp the range could point past the end
/// of the row and paint nothing.
pub(crate) fn horizontal_window(
    count: usize, card_width: f32, gap: f32, viewport: f32, offset_x: f32, overscan: usize,
) -> HorizontalWindow {
    if count == 0 {
        return HorizontalWindow {
            start: 0,
            end: 0,
            leading: 0.0,
            trailing: 0.0,
        };
    }

    let viewport = if viewport.is_finite() {
        viewport.max(0.0)
    } else {
        0.0
    };
    let offset_x = if offset_x.is_finite() { offset_x } else { 0.0 };
    let total = horizontal_content_width(count, card_width, gap);
    let stride = (card_width + gap).max(0.001);

    let (start, end) = {
        let max_offset = (total - viewport).max(0.0);
        let left = (-offset_x).clamp(0.0, max_offset);
        let right = (left + viewport).min(total);

        // The first card whose right edge is past `left`. The subtraction by
        // the card width (not the stride) is what keeps a left edge that falls
        // inside the first card from starting at card one.
        let first =
            ((((left - card_width) / stride).floor() + 1.0).max(0.0) as usize).min(count - 1);
        // The last card whose left edge is before `right`. At an exact boundary
        // the next card is not visible yet, hence the `ceil` minus one.
        let last = (((right / stride).ceil().max(1.0) as usize) - 1).min(count - 1);
        let first = first.min(last);

        (
            first.saturating_sub(overscan),
            (last + 1 + overscan).min(count),
        )
    };

    let leading = start as f32 * stride;
    // Every rendered cell owns its trailing gap except the row's final card, so
    // the spacer must resume exactly at `end * stride`.
    let trailing = if end < count {
        (total - end as f32 * stride).max(0.0)
    } else {
        0.0
    };

    HorizontalWindow {
        start,
        end,
        leading,
        trailing,
    }
}

/// Builds the children of a horizontally virtualised row: a leading spacer, a
/// fixed-width cell per rendered card (the gap lives on the cell, not on the
/// flex container), and a trailing spacer.
pub(crate) fn horizontal_strip(
    window: HorizontalWindow, count: usize, card_width: f32, gap: f32,
    mut render: impl FnMut(usize) -> AnyElement,
) -> Vec<AnyElement> {
    let mut children = Vec::with_capacity(window.len() + 2);
    if window.leading > 0.0 {
        children.push(div().flex_none().w(px(window.leading)).into_any_element());
    }
    for index in window.start..window.end.min(count) {
        let cell_width = card_width + if index + 1 == count { 0.0 } else { gap };
        children.push(
            div()
                .flex_none()
                .w(px(cell_width))
                .child(render(index))
                .into_any_element(),
        );
    }
    if window.trailing > 0.0 {
        children.push(div().flex_none().w(px(window.trailing)).into_any_element());
    }
    children
}

/// Up to two initials, which is what the legacy fallback label showed.
fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

/// A watch-progress bar, drawn over the bottom of a card.
///
/// `user_data.played_percentage` is what the server reports for a part-watched
/// item; the resume position is the fallback for a server that sent the position
/// but not the percentage. An untouched or finished item has no fraction at all,
/// so a fresh shelf is not a wall of empty bars.
fn progress_fraction(item: &MediaItem) -> Option<f32> {
    let reported = item
        .user_data
        .as_ref()
        .and_then(|data| data.played_percentage)
        .filter(|fraction| *fraction > 0.0 && *fraction < 100.0)
        .map(|fraction| (fraction / 100.0) as f32);
    reported.or_else(|| {
        let position = item.resume_seconds();
        let runtime = item.runtime_seconds()?;
        (runtime > 0.0 && position > 0.0).then(|| (position / runtime).clamp(0.0, 1.0) as f32)
    })
}

/// The watch bar on the bottom edge of a portrait card or a list row.
///
/// It is anchored to the edge because that is where a poster's artwork ends and
/// because a row's bar must not move when the row's text wraps differently.
fn progress_bar(fraction: f32, theme: Theme) -> Div {
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .w_full()
        .h(px(3.0))
        .bg(theme.border.opacity(0.6))
        .child(
            div()
                .h_full()
                .w(relative(fraction))
                .bg(theme.accent)
                .rounded_full(),
        )
}

/// The progress line on a landscape card: thin, inset, and on its own track.
///
/// A 16:9 still carries its caption inside the artwork, so the line moves in
/// from the edge and sits below the text. The translucent track is what keeps a
/// lavender line visible over a bright frame.
fn card_progress(fraction: f32, theme: Theme) -> Div {
    div()
        .absolute()
        .left(px(SPACE_2))
        .right(px(SPACE_2))
        .bottom(px(SPACE_2))
        .h(px(3.0))
        .rounded_full()
        .bg(theme.background.opacity(0.55))
        .child(
            div()
                .h_full()
                .w(relative(fraction))
                .rounded_full()
                .bg(theme.accent),
        )
}

/// A poster/tile card.
///
/// `width`/`height` are explicit so a virtualised grid can guarantee a uniform
/// row height; the caller derives them from the container width.
pub fn card(
    item: &MediaItem, shape: CardShape, width: Pixels, theme: Theme, nav: &Nav,
) -> impl IntoElement {
    let _timer = crate::perf::time("widgets.card");
    let height = shape.height(width);
    let (preferred, fallback) = if shape == CardShape::Backdrop {
        (image_type::THUMB, image_type::PRIMARY)
    } else {
        (image_type::PRIMARY, image_type::THUMB)
    };
    let url = card_image_url(nav.session(), item, preferred, 300)
        .or_else(|| card_image_url(nav.session(), item, fallback, 300));

    let id = item.id.clone();
    // A refcounted title: the card shows it twice (artwork label, caption) and
    // an extra `String` copy per card per frame is what a scroll pays for.
    let title = SharedString::from(display_title(item));
    let subtitle = card_subtitle(item);
    let artwork_group = SharedString::from(format!("card-art-{id}"));
    let folder = uses_folder_treatment(item, url.is_some());

    let mut artwork_stack = if folder {
        folder_artwork(item, theme, width, height, artwork_group.clone())
    } else {
        artwork(url, theme, width, height, &title, artwork_group.clone())
    };
    // §9.2: a slight lift on hover, and nothing more. A wash over the artwork
    // reads as "this is clickable" without moving the card, so neighbours never
    // shift under the pointer.
    artwork_stack = artwork_stack.child(
        div()
            .absolute()
            .inset_0()
            .rounded(px(RADIUS_CARD))
            .bg(theme.hover_overlay.opacity(0.0))
            .group_hover(artwork_group.clone(), move |style| {
                style.bg(theme.hover_overlay)
            }),
    );
    if item.is_played() {
        artwork_stack = artwork_stack.child(
            div()
                .absolute()
                .top_1()
                .right_1()
                .rounded_full()
                .bg(theme.background.opacity(0.8))
                .px_1()
                .text_xs()
                .text_color(theme.accent)
                .child("✓"),
        );
    }
    let progress = progress_fraction(item);

    let nav = nav.clone();
    // A refcounted copy for the accessible label, taken before the branch below
    // moves the title into whichever caption that shape uses.
    let label = title.clone();
    // A landscape card is small enough that a caption underneath costs more
    // height than it earns; the title rides on the artwork over a scrim
    // instead, which is also what keeps a continue-watching rail compact. The
    // caption is built here, in the same branch that moves the title, so the two
    // shapes cannot drift apart in what they show.
    let caption = if shape == CardShape::Backdrop {
        // The scrim is painted before the progress line: a landscape card's bar
        // sits at the bottom of the artwork, and the scrim is opaque there.
        let mut stack = artwork_stack
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS_CARD))
                    .bg(bottom_scrim(theme, 0.3, 1.0)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .px(px(SPACE_3))
                    .pt(px(SPACE_2))
                    // Clear the progress line that sits inside the artwork.
                    .pb(px(if progress.is_some() { SPACE_6 } else { SPACE_3 }))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(title),
                    )
                    .when(!subtitle.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.text_muted)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(subtitle),
                        )
                    }),
            );
        if let Some(fraction) = progress {
            stack = stack.child(card_progress(fraction, theme));
        }
        artwork_stack = stack;
        None
    } else {
        if let Some(fraction) = progress {
            artwork_stack = artwork_stack.child(progress_bar(fraction, theme));
        }
        Some(card_caption(title, subtitle, theme))
    };

    let debug_id = id.clone();
    let mut element = div()
        .id(SharedString::from(format!("card-{id}")))
        .debug_selector(move || format!("card-{debug_id}"))
        .aria_label(label)
        .w(width)
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(CARD_CAPTION_GAP))
        .cursor_pointer()
        .on_click(move |_, _, cx| nav.detail(id.clone(), cx))
        .child(artwork_stack);
    if let Some(caption) = caption {
        element = element.child(caption);
    }
    element
}

/// A card's two-line caption. The box is present even when the second line is
/// empty, so every card in a row ends on the same baseline.
fn card_caption(title: SharedString, subtitle: String, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .h(px(CARD_CAPTION_HEIGHT))
        .min_w(px(0.0))
        .child(
            div()
                .w_full()
                .text_sm()
                .text_color(theme.text)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(title),
        )
        .child(
            div()
                .w_full()
                .text_xs()
                .text_color(theme.text_muted)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(subtitle),
        )
}

/// Whether a server item is a browsable folder rather than a playable title.
///
/// A box set with its own poster keeps the poster; the stacked treatment is for
/// containers the server sent without artwork, and for the library's own folder
/// type.
fn uses_folder_treatment(item: &MediaItem, has_artwork: bool) -> bool {
    matches!(item.item_type.as_str(), "Folder" | "CollectionFolder")
        || (!has_artwork && matches!(item.item_type.as_str(), "BoxSet" | "Playlist" | "Season"))
}

/// A folder card drawn as a short stack of rounded panels.
///
/// Library folders routinely have no image. The old fallback was one large
/// initial, which looked like a broken poster; the stack reads as a container
/// while keeping the same 2:3 footprint as the films beside it.
fn folder_artwork(
    item: &MediaItem, theme: Theme, width: Pixels, height: Pixels, group: SharedString,
) -> Div {
    let inset = px(SPACE_2);
    let front_width = width - inset;
    let front_height = height - inset;
    let corner = px(RADIUS_CARD);

    div()
        .relative()
        .w(width)
        .h(height)
        .flex_none()
        .overflow_hidden()
        .group(group)
        .child(
            div()
                .absolute()
                .top(inset)
                .left(inset)
                .w(front_width)
                .h(front_height)
                .rounded(corner)
                .bg(theme.surface_elevated)
                .border_1()
                .border_color(tokens::wash(ARTWORK_HAIRLINE_ALPHA)),
        )
        .child(
            div()
                .absolute()
                .top(px(SPACE_1))
                .left(px(SPACE_1))
                .w(front_width)
                .h(front_height)
                .rounded(corner)
                .bg(theme.surface_hover),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(front_width)
                .h(front_height)
                .rounded(corner)
                .overflow_hidden()
                .bg(theme.surface)
                .child(folder_glyph(theme, width))
                .when_some(
                    item.child_count.filter(|count| *count > 0),
                    |this, count| {
                        this.child(
                            div()
                                .absolute()
                                .top(px(SPACE_2))
                                .right(px(SPACE_2))
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(theme.background.opacity(0.86))
                                .text_xs()
                                .text_color(theme.text)
                                .child(count.to_string()),
                        )
                    },
                )
                .child(artwork_hairline()),
        )
}

/// The folder mark itself: a tab and a body, painted from the palette rather
/// than an emoji so it stays monochrome in both themes.
fn folder_glyph(theme: Theme, card_width: Pixels) -> Div {
    let width = card_width * 0.44;
    let height = width * 0.72;
    let fill = theme.text_muted.opacity(0.55);

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .w(width)
                .h(height)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(4.0))
                        .w(width * 0.38)
                        .h(height * 0.34)
                        .rounded(px(RADIUS_CARD / 4.0))
                        .bg(fill),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(height * 0.78)
                        .rounded(px(RADIUS_CARD / 2.0))
                        .border_1()
                        .border_color(theme.text_muted.opacity(0.45))
                        .bg(fill),
                ),
        )
}

/// The line a card leads with: a name, or a series' episode label.
pub fn display_title(item: &MediaItem) -> String {
    if let (Some(series), Some(index)) = (&item.series_name, item.index_number) {
        return format!("{series} · E{index}");
    }
    if item.name.is_empty() {
        item.id.clone()
    } else {
        item.name.clone()
    }
}

/// The muted second line: year, runtime, or the album for a track.
fn card_subtitle(item: &MediaItem) -> String {
    let mut parts = Vec::new();
    // An episode is identified by its place in the series, not by a year it
    // shares with every other episode.
    if let (Some(parent), Some(index)) = (item.parent_index_number, item.index_number) {
        parts.push(format!("S{parent} · E{index}"));
    } else if let Some(year) = item.production_year {
        parts.push(year.to_string());
    }
    // What a continue-watching card is for: how much is left, when the server
    // told us both numbers.
    match remaining_label(item) {
        Some(remaining) => parts.push(remaining),
        None => {
            if let Some(runtime) = item.runtime_label() {
                parts.push(runtime);
            }
        }
    }
    if parts.is_empty()
        && let Some(album) = &item.album
    {
        parts.push(album.clone());
    }
    parts.join(" · ")
}

/// `M:SS`/`H:MM:SS` left to watch, when the item is part-watched.
fn remaining_label(item: &MediaItem) -> Option<String> {
    let runtime = item.runtime_seconds()?;
    let position = item.resume_seconds();
    (position > 1.0 && runtime > position).then(|| format_seconds(runtime - position))
}

/// A horizontal rail of cards.
///
/// GPUI has no carousel; this is an `overflow_x` container tracked by a
/// [`gpui::ScrollHandle`], with arrow buttons that move it a page at a time.
/// The arrows are what make it usable with a mouse wheel, which only scrolls
/// vertically.
pub struct Rail {
    pub title: String,
    /// Shared so a Home repaint clones a pointer, not the items.
    pub items: Arc<[MediaItem]>,
    pub shape: CardShape,
    pub scroll: gpui::ScrollHandle,
}

impl Rail {
    pub fn new(title: impl Into<String>, shape: CardShape) -> Self {
        Self {
            title: title.into(),
            items: Arc::from(Vec::new()),
            shape,
            scroll: gpui::ScrollHandle::new(),
        }
    }

    pub fn render(
        &self, theme: Theme, nav: &Nav, card_width: Pixels, estimated_viewport: f32,
        on_more: Option<Route>,
    ) -> impl IntoElement {
        let _timer = crate::perf::time("home.rail");
        let gap = RAIL_GAP;
        let width = f32::from(card_width);
        let count = self.items.len();
        let viewport = row_viewport(&self.scroll, estimated_viewport, width, gap);
        let window = horizontal_window(
            count,
            width,
            gap,
            viewport,
            f32::from(self.scroll.offset().x),
            HORIZONTAL_OVERSCAN,
        );
        let content_width = horizontal_content_width(count, width, gap);
        // On the first frame only the estimate is available. Showing the arrows
        // when it says the row overflows is harmless; they disappear once the
        // row is measured. Hiding them until then would make a wide rail
        // unscrollable by mouse.
        let has_overflow = content_width > viewport + 0.5;
        let step = width + gap;

        // Every control on a rail header lives in one right-hand group. As
        // separate children of a `justify_between` row, the arrows floated in the
        // middle of the header whenever a "More" link was also present.
        let mut controls = div().flex().flex_row().items_center().gap_1();
        if has_overflow {
            controls = controls
                .child(rail_arrow(
                    format!("rail-prev-{}", self.title),
                    "‹",
                    theme,
                    {
                        let handle = self.scroll.clone();
                        move |window, _cx| step_rail(&handle, step, window)
                    },
                ))
                .child(rail_arrow(
                    format!("rail-next-{}", self.title),
                    "›",
                    theme,
                    {
                        let handle = self.scroll.clone();
                        move |window, _cx| step_rail(&handle, -step, window)
                    },
                ));
        }
        if let Some(route) = on_more {
            let nav = nav.clone();
            controls = controls.child(rail_more_button(
                format!("rail-more-{}", self.title),
                theme,
                move |_, _, cx| nav.go(route.clone(), cx),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .w_full()
                    .child(section_header(self.title.clone(), theme))
                    .child(controls),
            )
            .child(if self.items.is_empty() {
                div()
                    .w_full()
                    .py_1()
                    .text_sm()
                    .text_color(theme.text_muted)
                    .child(t("Nothing here yet."))
                    .into_any_element()
            } else {
                div()
                    .id(SharedString::from(format!("rail-{}", self.title)))
                    .flex()
                    .flex_row()
                    // The gap is carried by each cell, not by `gap()`, so the
                    // leading/trailing spacers can reproduce the exact content
                    // width while only a window of cards exists.
                    .w_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .children(horizontal_strip(
                        window,
                        count,
                        width,
                        gap,
                        |index| match self.items.get(index) {
                            Some(item) => {
                                card(item, self.shape, card_width, theme, nav).into_any_element()
                            }
                            None => div().into_any_element(),
                        },
                    ))
                    .into_any_element()
            })
    }
}

/// Moves a rail by one whole card (including the gap) and repaints immediately.
///
/// `set_offset` only writes the handle; without a repaint the new offset is not
/// visible until something else happens to dirty the window. Only this window
/// needs the redraw, so the arrow does not force every window in the app to
/// paint. The step must be the real stride, or a click would stop in the middle
/// of the gap.
fn step_rail(handle: &gpui::ScrollHandle, step: f32, window: &mut gpui::Window) {
    let current = f32::from(handle.offset().x);
    let max = -f32::from(handle.max_offset().x);
    handle.set_offset(gpui::point(px((current + step).clamp(max, 0.0)), px(0.0)));
    window.refresh();
}

/// The heading above a rail or a library section.
///
/// One size for every browsing page. Home's shelf headers used to be 18 px, the
/// rails 20 and the favourites rows 16, which is why no two sections on the same
/// page lined up.
pub fn section_header(title: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .text_size(px(20.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(title.into())
}

/// The "More" link on a rail header.
///
/// A link rather than a filled button: it sits beside a section title and must
/// not read as the row's primary action.
pub fn rail_more_button(
    id: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_SMALL_BUTTON))
        .text_sm()
        .text_color(theme.accent)
        .cursor_pointer()
        .hover({
            let accent = theme.accent;
            move |style| style.bg(accent.opacity(0.12))
        })
        .on_click(on_click)
        .aria_label(t("More"))
        .child(t("More"))
}

fn rail_arrow(
    id: impl Into<SharedString>, glyph: &'static str, theme: Theme,
    on_click: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .w(px(26.0))
        .h(px(26.0))
        .rounded_full()
        .bg(theme.surface)
        .text_color(theme.text_muted)
        .cursor_pointer()
        .hover({
            let accent = theme.accent;
            move |style| style.bg(accent.opacity(0.2)).text_color(accent)
        })
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(glyph)
}

/// A tall row for an episode or a track: artwork, title, secondary line, and the
/// runtime on the right.
///
/// Uniform height so an episode list can be virtualised.
pub fn list_row(
    item: &MediaItem, theme: Theme, nav: &Nav, height: Pixels, show_backdrop: bool,
) -> impl IntoElement {
    let width = height * 1.6;
    // Ask for twice the logical width so the image stays sharp on a HiDPI
    // display; `f32::from` is the public way to read a `Pixels` value.
    let url = card_image_url(
        nav.session(),
        item,
        if show_backdrop {
            image_type::PRIMARY
        } else {
            image_type::THUMB
        },
        (f32::from(width) * 2.0) as u32,
    );
    let id = item.id.clone();
    let title = display_title(item);
    let secondary = row_secondary(item);
    let runtime = item.runtime_label().unwrap_or_default();
    let watched = item.is_played();
    let resume = item.resume_seconds();

    let mut row = div()
        .id(SharedString::from(format!("row-{id}")))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .w_full()
        .h(height)
        .px_3()
        .rounded(px(RADIUS_CARD))
        .cursor_pointer()
        .hover({
            let surface = theme.surface;
            move |style| style.bg(surface.opacity(0.6))
        })
        .on_click({
            let nav = nav.clone();
            let id = id.clone();
            move |_, _, cx| nav.detail(id.clone(), cx)
        })
        .child(artwork(
            url,
            theme,
            width,
            height - px(8.0),
            &title,
            SharedString::from(format!("row-art-{id}")),
        ))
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
                        .text_color(if watched {
                            theme.text_muted
                        } else {
                            theme.text
                        })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(secondary),
                ),
        )
        .when(resume > 0.0, |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(theme.accent)
                    .child(t_fmt("Resume {time}", &[("time", &format_seconds(resume))])),
            )
        })
        .when(!runtime.is_empty(), |this| {
            this.child(div().text_xs().text_color(theme.text_muted).child(runtime))
        });

    if let Some(fraction) = progress_fraction(item) {
        // The bar is absolutely positioned, so the row needs to be a positioning
        // context for it.
        row = row.relative().child(progress_bar(fraction, theme));
    }

    row
}

/// The muted second line of a row: episode label, album artist, or genre-ish
/// metadata the server already sent.
fn row_secondary(item: &MediaItem) -> String {
    if let (Some(parent), Some(index)) = (item.parent_index_number, item.index_number) {
        return format!("S{parent} · E{index}");
    }
    if let Some(artists) = item.artists.as_ref().filter(|artists| !artists.is_empty()) {
        return artists.join(", ");
    }
    if let Some(overview) = item.overview.as_ref().filter(|text| !text.is_empty()) {
        return overview.clone();
    }
    if let Some(year) = item.production_year {
        return year.to_string();
    }
    String::new()
}

/// `M:SS`/`H:MM:SS` for a resume position.
fn format_seconds(seconds: f64) -> String {
    tsukimi_core::models::format_seconds(seconds.max(0.0) as i64)
}

pub fn spinner(theme: Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .py_8()
        .text_sm()
        .text_color(theme.text_muted)
        .child(t("Loading…"))
        .into_any_element()
}

/// A loading line pinned to the start of its container.
///
/// Search states live directly under a 640 px field; centring them in the page
/// would read as a separate empty screen rather than as feedback on that field.
pub fn spinner_inline(theme: Theme) -> AnyElement {
    div()
        .w_full()
        .py_1()
        .text_sm()
        .text_color(theme.text_muted)
        .child(t("Loading…"))
        .into_any_element()
}

pub fn empty_block(message: &str, theme: Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .py_8()
        .text_sm()
        .text_color(theme.text_muted)
        .child(message.to_string())
        .into_any_element()
}

/// The same empty-state language as [`empty_block`], aligned for a bounded
/// column rather than centred in a whole page.
pub fn empty_block_inline(message: &str, theme: Theme) -> AnyElement {
    div()
        .w_full()
        .py_1()
        .text_sm()
        .text_color(theme.text_muted)
        .child(message.to_string())
        .into_any_element()
}

pub fn error_block(message: &str, theme: Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .w_full()
        .py_8()
        .child(
            div()
                .text_sm()
                .text_color(theme.text)
                .child(t("Something went wrong")),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.text_muted)
                .child(message.to_string()),
        )
        .into_any_element()
}

/// An error at the start of a bounded column. The title stays on its own line so
/// the server's message can wrap without losing the "what happened" label.
pub fn error_block_inline(message: &str, theme: Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap_1()
        .w_full()
        .py_1()
        .child(
            div()
                .text_sm()
                .text_color(theme.text_muted)
                .child(t("Something went wrong")),
        )
        .child(
            div()
                .text_sm()
                .text_color(theme.text_muted)
                .child(message.to_string()),
        )
        .into_any_element()
}

/// A filled button.
pub fn primary_button(
    id: impl Into<SharedString>, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded(px(RADIUS_SMALL_BUTTON))
        .bg(theme.accent)
        .text_color(theme.on_accent)
        .text_sm()
        .cursor_pointer()
        .hover({
            let accent = theme.accent;
            move |style| style.bg(accent.opacity(0.85))
        })
        .on_click(on_click)
        .child(label.into())
}

/// A quiet button: same shape, no fill.
pub fn flat_more_button(
    id: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .w(px(32.0))
        .h(px(26.0))
        .flex()
        .justify_center()
        .items_center()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text)
        .cursor_pointer()
        .hover(move |style| style.text_color(theme.accent))
        .on_click(on_click)
        .child(icon(Icon::More, 16.0, theme.text))
}

pub fn ghost_button(
    id: impl Into<SharedString>, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded(px(RADIUS_SMALL_BUTTON))
        .border_1()
        .border_color(theme.border)
        .text_color(theme.text)
        .text_sm()
        .cursor_pointer()
        .hover({
            let surface = theme.surface;
            move |style| style.bg(surface)
        })
        .on_click(on_click)
        .child(label.into())
}

/// A horizontal divider, which is how sections are separated everywhere.
pub fn divider(theme: Theme) -> Div {
    div().w_full().h(px(1.0)).bg(theme.border)
}

/// A key/value metadata line on the detail page.
pub fn meta_line(label: &str, value: String, theme: Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .gap_2()
        .text_sm()
        .child(
            div()
                .w(px(120.0))
                .flex_none()
                .text_color(theme.text_muted)
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w_0().text_color(theme.text).child(value))
}

/// A tinted chip, used for genres, ratings and tags.
pub fn chip(text: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(theme.surface)
        .text_xs()
        .text_color(theme.text_muted)
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsukimi_core::models::{
        Account,
        ServerType,
    };

    fn signed_in() -> Session {
        signed_in_at("http://localhost:8096/", "u1", "very-secret-token")
    }

    fn signed_in_at(server_url: &str, user_id: &str, token: &str) -> Session {
        let session = Session::detached();
        session.use_account(&Account {
            server_url: server_url.into(),
            server_name: "test".into(),
            user_id: user_id.into(),
            username: "tester".into(),
            access_token: token.into(),
            server_type: Some(ServerType::Jellyfin),
        });
        session
    }

    fn tagged_item() -> MediaItem {
        MediaItem {
            id: "item-1".into(),
            name: "Item".into(),
            item_type: "Movie".into(),
            primary_image_tag: Some("tag-1".into()),
            ..Default::default()
        }
    }

    /// The thin line on a card comes from the server's percentage, falls back to
    /// the resume position, and is absent for an item that is finished or has not
    /// been started — a fresh shelf must not be a wall of empty bars.
    #[test]
    fn a_card_draws_progress_only_for_a_part_watched_item() {
        use tsukimi_core::models::UserData;

        let mut item = tagged_item();
        assert_eq!(
            progress_fraction(&item),
            None,
            "an untouched item has no bar"
        );

        item.user_data = Some(UserData {
            played_percentage: Some(42.0),
            ..Default::default()
        });
        let fraction = progress_fraction(&item).expect("a part-watched item has a bar");
        assert!((fraction - 0.42).abs() < 1e-6, "got {fraction}");

        // Finished and untouched are both "no bar", not a full or empty one.
        for percentage in [0.0, 100.0] {
            item.user_data = Some(UserData {
                played_percentage: Some(percentage),
                ..Default::default()
            });
            assert_eq!(progress_fraction(&item), None, "{percentage}% draws no bar");
        }

        // A server that sent a position but no percentage still gets a bar.
        item.user_data = Some(UserData {
            playback_position_ticks: Some(1_800 * 10_000_000),
            ..Default::default()
        });
        item.run_time_ticks = Some(3_600 * 10_000_000);
        let fraction = progress_fraction(&item).expect("the resume position is enough");
        assert!((fraction - 0.5).abs() < 1e-6, "got {fraction}");
    }

    #[test]
    fn card_urls_are_stable_and_authorized() {
        let session = signed_in();
        let item = tagged_item();
        let first = card_image_url(&session, &item, image_type::PRIMARY, 300)
            .expect("the fixture has a primary image");
        let second = card_image_url(&session, &item, image_type::PRIMARY, 300)
            .expect("a cache hit returns the same shape");

        assert_eq!(first, second);
        let token = session
            .client()
            .expect("the fixture signs in")
            .access_token()
            .to_owned();
        assert!(first.contains(&format!("ApiKey={token}")));
        assert!(first.contains("tag=tag-1"));
    }

    /// The point of the template cache: the credential must be appended at use,
    /// never stored in the memoised value.
    #[test]
    fn the_url_cache_never_stores_the_token() {
        let session = signed_in();
        let token = session
            .client()
            .expect("the fixture signs in")
            .access_token()
            .to_owned();
        card_image_url(&session, &tagged_item(), image_type::PRIMARY, 300).unwrap();

        let cache = image_cache().lock().unwrap();
        for value in cache.values().flatten() {
            assert!(
                !value.template.contains(&token),
                "a cached URL template contained the account token"
            );
        }
    }

    /// The cache used to be keyed by epoch alone. Two detached sessions both
    /// start at epoch 0, so the second server's card received the first server's
    /// URL — with the second account's token appended to it. That both showed the
    /// wrong artwork and sent a credential to a server it did not belong to.
    #[test]
    fn image_templates_are_scoped_to_the_server_and_user() {
        let first_server = signed_in_at("http://one.example:8096/", "u1", "token-one");
        let second_server = signed_in_at("http://two.example:8096/", "u1", "token-two");
        assert_eq!(
            first_server.cache().epoch(),
            second_server.cache().epoch(),
            "the regression only exists when both sessions share an epoch"
        );

        let item = tagged_item();
        let first = card_image_url(&first_server, &item, image_type::PRIMARY, 300)
            .expect("the fixture has a primary image");
        let second = card_image_url(&second_server, &item, image_type::PRIMARY, 300)
            .expect("the second server has the same item id");

        assert!(first.starts_with("http://one.example:8096/"));
        assert!(second.starts_with("http://two.example:8096/"));
        assert!(first.contains("token-one"));
        assert!(second.contains("token-two"));
        assert!(
            !first.contains("token-two"),
            "the second account's token must never be sent to the first server"
        );
    }

    /// A changed tag is a different image at the same URL path. The template
    /// cache must notice, or a refreshed library keeps the old thumbnail.
    #[test]
    fn a_changed_image_tag_is_not_served_from_the_cached_template() {
        let session = signed_in();
        let mut item = tagged_item();
        item.id = "tag-change-item".into();

        let first = card_image_url(&session, &item, image_type::PRIMARY, 300).unwrap();
        assert!(first.contains("tag=tag-1"));

        item.primary_image_tag = Some("tag-2".into());
        let second = card_image_url(&session, &item, image_type::PRIMARY, 300).unwrap();
        assert!(second.contains("tag=tag-2"));
        assert_ne!(first, second);
    }

    #[test]
    fn clearing_the_session_cache_invalidates_image_templates() {
        let session = signed_in();
        let before = card_image_url(&session, &tagged_item(), image_type::PRIMARY, 300).unwrap();
        session.cache().clear();
        let after = card_image_url(&session, &tagged_item(), image_type::PRIMARY, 300).unwrap();
        assert_eq!(before, after, "the recomputed URL is still the right one");
    }

    fn rendered_width(count: usize, card_width: f32, gap: f32, window: HorizontalWindow) -> f32 {
        let mut width = window.leading + window.trailing;
        for index in window.start..window.end {
            width += card_width + if index + 1 == count { 0.0 } else { gap };
        }
        width
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.01,
            "expected {expected}, got {actual}"
        );
    }

    /// A long row: the window must be a small slice, and the spacers plus the
    /// cells must still add up to every card and every real gap.
    #[test]
    fn a_long_row_renders_only_a_window_but_keeps_its_full_width() {
        let (count, card, gap) = (1000, 200.0, 20.0);
        let total = horizontal_content_width(count, card, gap);
        let window = horizontal_window(count, card, gap, 800.0, 0.0, 1);

        assert_eq!(window.start, 0);
        assert_eq!(window.end, 5, "four visible cards plus one of overscan");
        assert_eq!(window.leading, 0.0);
        assert_close(rendered_width(count, card, gap, window), total);
    }

    /// The middle of a long row: only the visible cards and one neighbour on
    /// each side are built, and the leading spacer lands on a card boundary.
    #[test]
    fn a_middle_offset_renders_the_visible_cards_and_their_neighbours() {
        let (count, card, gap, viewport) = (1000, 200.0, 20.0, 800.0);
        let total = horizontal_content_width(count, card, gap);
        let window = horizontal_window(count, card, gap, viewport, -1000.0, 1);

        assert_eq!(window.start, 3, "one card before the first visible card");
        assert_eq!(
            window.end, 10,
            "through the last visible card and one after"
        );
        assert_close(window.leading, 3.0 * (card + gap));
        assert_close(window.trailing, total - 10.0 * (card + gap));
        assert_close(rendered_width(count, card, gap, window), total);
    }

    /// Jumping to the tail must include the final card and leave no trailing
    /// spacer (the last cell does not carry a gap).
    #[test]
    fn the_end_of_the_row_is_reachable_without_a_blank_band() {
        let (count, card, gap, viewport) = (1000, 200.0, 20.0, 800.0);
        let total = horizontal_content_width(count, card, gap);
        let window = horizontal_window(count, card, gap, viewport, -(total - viewport), 1);

        assert_eq!(window.end, count);
        assert_eq!(window.trailing, 0.0);
        assert!(window.start <= count - 1);
        assert_close(rendered_width(count, card, gap, window), total);
    }

    /// A resize frame: the handle still reports the old width while the window
    /// has already grown. The row must follow the estimate and add one card, and
    /// must not add it once the measurement catches up.
    #[test]
    fn a_widening_resize_builds_one_card_past_the_estimate() {
        assert_close(viewport_with_resize_slack(1050.0, 1050.0, 216.0), 1050.0);
        assert_close(viewport_with_resize_slack(1050.0, 1250.0, 216.0), 1466.0);
        // A narrowing resize only overbuilds from the stale width.
        assert_close(viewport_with_resize_slack(1250.0, 1050.0, 216.0), 1250.0);
        // An unmeasured row is the estimate plus the resize card.
        assert_close(viewport_with_resize_slack(0.0, 1050.0, 216.0), 1266.0);
    }

    /// A resize is the stale-bounds case: the old offset can point past the new
    /// maximum, and the window must clamp instead of rendering an empty range.
    #[test]
    fn a_wider_viewport_reveals_more_cards_and_clamps_a_stale_offset() {
        let (count, card, gap) = (20, 200.0, 20.0);
        let total = horizontal_content_width(count, card, gap);

        let narrow = horizontal_window(count, card, gap, 800.0, 0.0, 1);
        let wide = horizontal_window(count, card, gap, 1600.0, 0.0, 1);
        assert!(wide.end > narrow.end, "a wider viewport needs more cards");
        assert_close(rendered_width(count, card, gap, narrow), total);
        assert_close(rendered_width(count, card, gap, wide), total);

        // A resize can leave the handle's offset past the new maximum. The
        // window must clamp to the final card instead of rendering nothing.
        let stale = horizontal_window(count, card, gap, 4000.0, -(total - 800.0), 1);
        assert_eq!(stale.end, count, "the widened row reaches its final card");
        assert!(stale.start < count);
        assert_eq!(stale.trailing, 0.0);
        assert_close(rendered_width(count, card, gap, stale), total);
    }

    /// The first frame has no measured viewport. The window estimate plus one
    /// resize card must cover a real 1280 px page without building the old
    /// fixed twenty cards.
    #[test]
    fn an_unmeasured_row_uses_the_estimate_instead_of_a_fixed_window() {
        let (count, card, gap) = (1000, 200.0, 20.0);
        let total = horizontal_content_width(count, card, gap);
        let handle = gpui::ScrollHandle::new();
        let estimate = row_viewport(&handle, 1050.0, card, gap);
        assert_close(estimate, 1050.0 + card + gap);

        let window = horizontal_window(count, card, gap, estimate, 0.0, 1);
        assert_eq!(window.start, 0);
        assert_eq!(window.end, 7, "five cards, overscan and one resize card");
        assert_close(rendered_width(count, card, gap, window), total);
    }

    /// A viewport that is still zero must build a card, not a blank row; the
    /// next frame replaces it with the estimated or measured range.
    #[test]
    fn a_zero_viewport_still_builds_one_card_and_its_overscan() {
        let (count, card, gap) = (1000, 200.0, 20.0);
        let total = horizontal_content_width(count, card, gap);
        let window = horizontal_window(count, card, gap, 0.0, 0.0, 1);

        assert_eq!((window.start, window.end), (0, 2));
        assert_close(rendered_width(count, card, gap, window), total);
    }

    /// Tiny rows need no spacers and no overscan arithmetic that can overrun.
    #[test]
    fn tiny_rows_render_every_card() {
        let empty = horizontal_window(0, 200.0, 20.0, 800.0, 0.0, 1);
        assert_eq!(empty.len(), 0);
        assert_close(rendered_width(0, 200.0, 20.0, empty), 0.0);

        let one = horizontal_window(1, 200.0, 20.0, 800.0, 0.0, 1);
        assert_eq!((one.start, one.end), (0, 1));
        assert_eq!(one.trailing, 0.0);
        assert_close(rendered_width(1, 200.0, 20.0, one), 200.0);

        let two = horizontal_window(2, 200.0, 20.0, 800.0, 0.0, 1);
        assert_eq!((two.start, two.end), (0, 2));
        assert_close(rendered_width(2, 200.0, 20.0, two), 420.0);
    }
}
