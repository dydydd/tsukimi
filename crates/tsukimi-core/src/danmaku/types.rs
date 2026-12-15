//! The provider-neutral shapes the danmaku catalog hands out, plus the wire
//! conversions that produce them.
//!
//! The boundary is a plain `Serialize`-free struct set on purpose: `tsukimi-ui`
//! converts these into its own `Danmaku`/`MatchCandidate`/`EpisodeCandidate`, and
//! nothing in `tsukimi-core` may know those exist. Keeping the conversions here
//! rather than in the UI is what makes the unit mapping testable without a
//! compositor or a network.

use dandanapi_client::{
    AnimeType as ApiAnimeType,
    BangumiEpisode,
    CommentData,
    SearchAnimeDetails,
};

/// The medium, mirroring dandanplay's `AnimeType` one variant for one variant.
///
/// `tsukimi-ui` has its own copy of this enum (it predates this module and its
/// ordering drives a dropdown), so the two lists have to be kept in step by hand.
/// Both directions of the conversion below are exhaustive, which turns a variant
/// added on either side into a compile error instead of a silent medium mismatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AnimeType {
    #[default]
    TvSeries,
    TvSpecial,
    Ova,
    Movie,
    MusicVideo,
    Web,
    Other,
    JpMovie,
    JpDrama,
    Unknown,
    TmdbTv,
    TmdbMovie,
}

impl AnimeType {
    /// The token the API expects, matching the serde rename of
    /// [`ApiAnimeType`] case for case.
    pub fn api_name(self) -> &'static str {
        match self {
            AnimeType::TvSeries => "tvseries",
            AnimeType::TvSpecial => "tvspecial",
            AnimeType::Ova => "ova",
            AnimeType::Movie => "movie",
            AnimeType::MusicVideo => "musicvideo",
            AnimeType::Web => "web",
            AnimeType::Other => "other",
            AnimeType::JpMovie => "jpmovie",
            AnimeType::JpDrama => "jpdrama",
            AnimeType::Unknown => "unknown",
            AnimeType::TmdbTv => "tmdbtv",
            AnimeType::TmdbMovie => "tmdbmovie",
        }
    }
}

impl From<AnimeType> for ApiAnimeType {
    fn from(value: AnimeType) -> Self {
        match value {
            AnimeType::TvSeries => ApiAnimeType::Tvseries,
            AnimeType::TvSpecial => ApiAnimeType::Tvspecial,
            AnimeType::Ova => ApiAnimeType::Ova,
            AnimeType::Movie => ApiAnimeType::Movie,
            AnimeType::MusicVideo => ApiAnimeType::Musicvideo,
            AnimeType::Web => ApiAnimeType::Web,
            AnimeType::Other => ApiAnimeType::Other,
            AnimeType::JpMovie => ApiAnimeType::Jpmovie,
            AnimeType::JpDrama => ApiAnimeType::Jpdrama,
            AnimeType::Unknown => ApiAnimeType::Unknown,
            AnimeType::TmdbTv => ApiAnimeType::Tmdbtv,
            AnimeType::TmdbMovie => ApiAnimeType::Tmdbmovie,
        }
    }
}

impl From<ApiAnimeType> for AnimeType {
    fn from(value: ApiAnimeType) -> Self {
        match value {
            ApiAnimeType::Tvseries => AnimeType::TvSeries,
            ApiAnimeType::Tvspecial => AnimeType::TvSpecial,
            ApiAnimeType::Ova => AnimeType::Ova,
            ApiAnimeType::Movie => AnimeType::Movie,
            ApiAnimeType::Musicvideo => AnimeType::MusicVideo,
            ApiAnimeType::Web => AnimeType::Web,
            ApiAnimeType::Other => AnimeType::Other,
            ApiAnimeType::Jpmovie => AnimeType::JpMovie,
            ApiAnimeType::Jpdrama => AnimeType::JpDrama,
            ApiAnimeType::Unknown => AnimeType::Unknown,
            ApiAnimeType::Tmdbtv => AnimeType::TmdbTv,
            ApiAnimeType::Tmdbmovie => AnimeType::TmdbMovie,
        }
    }
}

/// One searchable title.
///
/// `mid` is dandanplay's `animeId`: the number the episode lookup takes back. It
/// is called `mid` here because that is what the UI trait calls it, and the two
/// names for one number is already one too many.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DanmakuMatch {
    pub mid: i64,
    pub title: String,
    /// `None` when the provider reports nothing, or reports a non-positive
    /// count, which would render as "0 episodes" and mean nothing.
    pub episode_count: Option<usize>,
    /// Display text for the medium.
    ///
    /// The API sends a localised `typeDescription` alongside the enum; that is
    /// what the legacy dialog put in this slot, so it is preferred and the enum's
    /// token is only a fallback. `None` when the provider sends neither.
    pub anime_type: Option<String>,
}

impl DanmakuMatch {
    /// `None` for a search hit with no `animeId`: without it the episode lookup
    /// has nothing to ask for, so the row could only be a dead end.
    pub(crate) fn from_api(details: SearchAnimeDetails) -> Option<Self> {
        let mid = details.anime_id?;
        let title = details.anime_title.unwrap_or_default();
        let episode_count = details
            .episode_count
            .and_then(|count| usize::try_from(count).ok())
            .filter(|count| *count > 0);
        let anime_type = details
            .type_description
            .filter(|description| !description.trim().is_empty())
            .or_else(|| {
                details
                    .r#type
                    .map(|kind| AnimeType::from(kind).api_name().to_string())
            });

        Some(Self {
            mid,
            title,
            episode_count,
            anime_type,
        })
    }
}

/// One episode of a matched title.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DanmakuEpisode {
    /// The id the comment fetch takes.
    pub episode_id: i64,
    pub title: String,
    /// 1-based episode number.
    ///
    /// The API sends this as a string that is *not* guaranteed to be numeric
    /// ("C1", "S1", "OVA"); a non-numeric value falls back to the episode's
    /// 1-based position in the list, which is what the legacy dialog used
    /// unconditionally.
    pub episode_number: Option<usize>,
}

impl DanmakuEpisode {
    /// `index` is the zero-based position in the provider's episode list.
    pub(crate) fn from_api(episode: BangumiEpisode, index: usize) -> Option<Self> {
        let episode_id = episode.episode_id?;
        let title = episode
            .episode_title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("Episode {}", index + 1));
        let episode_number = episode
            .episode_number
            .as_deref()
            .and_then(|number| number.trim().parse::<usize>().ok())
            .or_else(|| Some(index + 1));

        Some(Self {
            episode_id,
            title,
            episode_number,
        })
    }
}

/// Where a comment travels.
///
/// Only the three modes the overlay engine can place. Bilibili's reverse (6),
/// positioned (7) and code (8) modes have no lane in this engine, so they arrive
/// as [`DanmakuMode::Scroll`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DanmakuMode {
    /// Right to left. Bilibili mode 1.
    #[default]
    Scroll,
    /// Pinned near the top. Bilibili mode 5.
    TopCenter,
    /// Pinned near the bottom. Bilibili mode 4.
    BottomCenter,
}

impl DanmakuMode {
    /// Bilibili mode number to lane. Anything unrecognised scrolls rather than
    /// being dropped: losing the mode is better than losing the comment.
    pub fn from_bilibili(mode: u8) -> Self {
        match mode {
            4 => DanmakuMode::BottomCenter,
            5 => DanmakuMode::TopCenter,
            _ => DanmakuMode::Scroll,
        }
    }
}

/// One comment, with the provider's wire format already resolved.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DanmakuComment {
    pub content: String,
    /// Start time in **milliseconds** from the beginning of the video.
    ///
    /// The API sends seconds with two decimals (see [`DanmakuComment::from_api`]),
    /// while the overlay engine works in milliseconds, so the conversion happens
    /// exactly once, here.
    pub start_ms: f64,
    /// `0xRRGGBB`.
    ///
    /// The API defines this as `R*256*256 + G*256 + B`, so values above
    /// `0x00FF_FFFF` are outside the contract; the high bits are ignored by the
    /// UI's `DanmakuColor::from_rgb`.
    pub color: u32,
    pub mode: DanmakuMode,
}

impl DanmakuComment {
    /// White, the colour the overlay already documents as its fallback for
    /// unusable colour values.
    pub const WHITE: u32 = 0x00FF_FFFF;

    /// `None` when the comment has no renderable text.
    ///
    /// The legacy client filtered empty content out after conversion; doing it
    /// here means callers never see a comment that would draw nothing.
    pub(crate) fn from_api(comment: CommentData) -> Option<Self> {
        let content = comment.m?;
        if content.trim().is_empty() {
            return None;
        }

        let params = comment.p.as_deref().map(CommentParams::parse);

        Some(Self {
            content,
            start_ms: params
                .as_ref()
                .map(|params| params.start_seconds * 1000.0)
                .unwrap_or_default(),
            color: params
                .as_ref()
                .map(|params| params.color)
                .unwrap_or(Self::WHITE),
            mode: params
                .as_ref()
                .map(|params| DanmakuMode::from_bilibili(params.mode))
                .unwrap_or_default(),
        })
    }
}

/// The four comma-separated fields of a comment's `p` attribute:
/// `出现时间,模式,颜色,用户ID`.
///
/// Parsing is total: a field that is missing or unparsable falls back
/// individually, so one broken field cannot cost the whole comment. The legacy
/// conversion instead defaulted the colour to `0` (black) when the field was
/// unparsable and to white when `p` was absent entirely; white is used for both,
/// because a black comment on a black bar reads as a bug.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CommentParams {
    /// **Seconds** — the API's unit for this field.
    pub start_seconds: f64,
    pub mode: u8,
    pub color: u32,
}

impl CommentParams {
    pub(crate) fn parse(p: &str) -> Self {
        let mut fields = p.split(',');

        let start_seconds = fields
            .next()
            .and_then(|field| field.trim().parse::<f64>().ok())
            // A NaN or infinite start would poison sorting and lane allocation.
            .filter(|seconds| seconds.is_finite())
            .unwrap_or_default();
        let mode = fields
            .next()
            .and_then(|field| field.trim().parse::<u8>().ok())
            .unwrap_or_default();
        let color = fields
            .next()
            .and_then(|field| field.trim().parse::<u32>().ok())
            .unwrap_or(DanmakuComment::WHITE);

        Self {
            start_seconds,
            mode,
            color,
        }
    }
}

#[cfg(test)]
mod tests {
    use dandanapi_client::{
        BangumiEpisode,
        CommentData,
        SearchAnimeDetails,
    };

    use super::*;

    /// A search hit with every field the API can send, so each test can blank
    /// out only the field it is about.
    fn anime_details() -> SearchAnimeDetails {
        SearchAnimeDetails {
            anime_id: Some(18_319),
            bangumi_id: Some("18319".into()),
            anime_title: Some("Test Show".into()),
            r#type: Some(ApiAnimeType::Tvseries),
            type_description: Some("TV series".into()),
            image_url: None,
            start_date: None,
            episode_count: Some(12),
            rating: None,
            is_favorited: None,
        }
    }

    fn episode(episode_id: Option<i64>, number: Option<&str>) -> BangumiEpisode {
        BangumiEpisode {
            season_id: None,
            episode_id,
            episode_title: Some("Episode title".into()),
            episode_number: number.map(str::to_string),
            last_watched: None,
            air_date: None,
        }
    }

    fn comment(p: Option<&str>, m: Option<&str>) -> CommentData {
        CommentData {
            cid: None,
            p: p.map(str::to_string),
            m: m.map(str::to_string),
        }
    }

    /// Every variant of the generated `AnimeType`.
    ///
    /// Listed by hand because the enum is generated and has no `ALL`; the two
    /// tests below turn a variant that gains a sibling without a matching arm
    /// into a compile error on the `match` in this module, so this list going
    /// stale is the only silent failure mode and it is caught by them.
    fn all_api_types() -> Vec<ApiAnimeType> {
        vec![
            ApiAnimeType::Tvseries,
            ApiAnimeType::Tvspecial,
            ApiAnimeType::Ova,
            ApiAnimeType::Movie,
            ApiAnimeType::Musicvideo,
            ApiAnimeType::Web,
            ApiAnimeType::Other,
            ApiAnimeType::Jpmovie,
            ApiAnimeType::Jpdrama,
            ApiAnimeType::Unknown,
            ApiAnimeType::Tmdbtv,
            ApiAnimeType::Tmdbmovie,
        ]
    }

    #[test]
    fn anime_type_tokens_match_the_wire_format() {
        // Serialising the API enum is the only authority on the token spelling;
        // if the generated crate ever renames a variant this fails instead of
        // silently searching the wrong medium.
        for api in all_api_types() {
            let wire = serde_json::to_value(&api).expect("AnimeType serialises to a string");
            let token = wire.as_str().expect("a token, not a struct");
            assert_eq!(
                AnimeType::from(api).api_name(),
                token,
                "{token} is spelled differently on the wire"
            );
        }
    }

    #[test]
    fn anime_type_round_trips_both_ways() {
        // The generated enum has no `PartialEq`, so identity is compared through
        // its wire token, which is also what actually goes on the wire.
        for api in all_api_types() {
            let wire = serde_json::to_value(&api).expect("AnimeType serialises to a string");
            let back = serde_json::to_value(ApiAnimeType::from(AnimeType::from(api)))
                .expect("AnimeType serialises to a string");
            assert_eq!(back, wire);
        }
    }

    #[test]
    fn search_hits_map_to_matches() {
        let matched = DanmakuMatch::from_api(anime_details()).expect("has an id");

        assert_eq!(matched.mid, 18_319);
        assert_eq!(matched.title, "Test Show");
        assert_eq!(matched.episode_count, Some(12));
        assert_eq!(
            matched.anime_type.as_deref(),
            Some("TV series"),
            "the human-readable description is what the dialog shows"
        );
    }

    #[test]
    fn a_search_hit_without_an_id_is_skipped() {
        let mut details = anime_details();
        details.anime_id = None;

        assert!(
            DanmakuMatch::from_api(details).is_none(),
            "without an animeId the episode lookup has nothing to ask for"
        );
    }

    #[test]
    fn a_search_hit_without_a_description_falls_back_to_the_type_token() {
        let mut details = anime_details();
        details.type_description = None;

        let matched = DanmakuMatch::from_api(details).expect("has an id");
        assert_eq!(matched.anime_type.as_deref(), Some("tvseries"));

        let mut details = anime_details();
        details.type_description = Some("   ".into());
        details.r#type = Some(ApiAnimeType::Movie);
        let matched = DanmakuMatch::from_api(details).expect("has an id");
        assert_eq!(
            matched.anime_type.as_deref(),
            Some("movie"),
            "a blank description must not win over the token"
        );
    }

    #[test]
    fn a_search_hit_without_any_type_has_no_anime_type() {
        let mut details = anime_details();
        details.type_description = None;
        details.r#type = None;

        assert!(
            DanmakuMatch::from_api(details)
                .expect("has an id")
                .anime_type
                .is_none()
        );
    }

    #[test]
    fn non_positive_episode_counts_are_none() {
        for count in [None, Some(0), Some(-1)] {
            let mut details = anime_details();
            details.episode_count = count;
            let matched = DanmakuMatch::from_api(details).expect("has an id");
            assert_eq!(
                matched.episode_count, None,
                "a count of {count:?} would render as a meaningless row"
            );
        }
    }

    #[test]
    fn a_missing_title_maps_to_empty_text() {
        let mut details = anime_details();
        details.anime_title = None;

        assert_eq!(
            DanmakuMatch::from_api(details).expect("has an id").title,
            ""
        );
    }

    #[test]
    fn episodes_use_the_provider_number_when_it_is_numeric() {
        let mapped = DanmakuEpisode::from_api(episode(Some(99), Some("7")), 0).expect("has an id");

        assert_eq!(mapped.episode_id, 99);
        assert_eq!(mapped.episode_number, Some(7));
    }

    #[test]
    fn a_non_numeric_episode_number_falls_back_to_the_position() {
        // dandanplay sends "C1"/"S1"/"OVA" for specials; those are not numbers.
        let mapped = DanmakuEpisode::from_api(episode(Some(5), Some("C1")), 2).expect("has an id");

        assert_eq!(
            mapped.episode_number,
            Some(3),
            "position is 1-based, matching what the legacy dialog used"
        );
    }

    #[test]
    fn an_episode_without_a_number_still_gets_one() {
        let mapped = DanmakuEpisode::from_api(episode(Some(5), None), 4).expect("has an id");

        assert_eq!(mapped.episode_number, Some(5));
    }

    #[test]
    fn an_episode_without_an_id_is_skipped() {
        assert!(
            DanmakuEpisode::from_api(episode(None, Some("1")), 0).is_none(),
            "without an episodeId there is nothing to fetch comments for"
        );
    }

    #[test]
    fn an_episode_without_a_title_is_named_by_its_position() {
        let mut api_episode = episode(Some(5), Some("2"));
        api_episode.episode_title = None;

        let mapped = DanmakuEpisode::from_api(api_episode, 1).expect("has an id");
        assert_eq!(mapped.title, "Episode 2");
    }

    #[test]
    fn comment_parameters_split_into_time_mode_and_colour() {
        let params = CommentParams::parse("12.5,5,16711680,0");

        assert_eq!(params.start_seconds, 12.5);
        assert_eq!(params.mode, 5);
        assert_eq!(params.color, 16_711_680);
    }

    #[test]
    fn comment_time_is_seconds_on_the_wire_and_milliseconds_in_the_value() {
        // The API documents `出现时间` as "单位为秒" with two decimals, and the
        // overlay engine works in milliseconds.
        for (wire, millis) in [
            ("0", 0.0),
            ("1", 1000.0),
            ("12.34", 12_340.0),
            ("445.6", 445_600.0),
            ("789.01", 789_010.0),
        ] {
            let mapped =
                DanmakuComment::from_api(comment(Some(&format!("{wire},1,255,0")), Some("x")))
                    .expect("has content");
            assert!(
                (mapped.start_ms - millis).abs() < 1e-6,
                "{wire}s must be {millis}ms, got {}",
                mapped.start_ms
            );
        }
    }

    #[test]
    fn comment_modes_map_bilibili_to_lanes() {
        let cases = [
            (1u8, DanmakuMode::Scroll),
            (4, DanmakuMode::BottomCenter),
            (5, DanmakuMode::TopCenter),
            // Modes the engine cannot place keep their content and scroll.
            (6, DanmakuMode::Scroll),
            (7, DanmakuMode::Scroll),
            (8, DanmakuMode::Scroll),
            (0, DanmakuMode::Scroll),
            (u8::MAX, DanmakuMode::Scroll),
        ];

        for (mode, expected) in cases {
            assert_eq!(
                DanmakuMode::from_bilibili(mode),
                expected,
                "bilibili mode {mode}"
            );
        }
    }

    #[test]
    fn comment_colours_are_rrggbb() {
        for (wire, expected) in [
            ("16711680", 0x00FF_0000u32), // pure red
            ("65280", 0x0000_FF00),       // pure green
            ("255", 0x0000_00FF),         // pure blue
            ("0", 0x0000_0000),           // black is a real colour, not "unset"
            ("16777215", DanmakuComment::WHITE),
        ] {
            let mapped =
                DanmakuComment::from_api(comment(Some(&format!("1,1,{wire},0")), Some("x")))
                    .expect("has content");
            assert_eq!(mapped.color, expected, "colour {wire}");
        }
    }

    #[test]
    fn an_unparsable_colour_falls_back_to_white_not_black() {
        let mapped = DanmakuComment::from_api(comment(Some("1,1,not-a-number,0"), Some("x")))
            .expect("has content");

        assert_eq!(mapped.color, DanmakuComment::WHITE);
    }

    #[test]
    fn a_missing_or_short_p_keeps_the_content() {
        // Each field parses independently, so a truncated `p` degrades field by
        // field instead of losing the whole comment.
        for p in [None, Some("")] {
            let mapped = DanmakuComment::from_api(comment(p, Some("still here")))
                .expect("content is what makes a comment");
            assert_eq!(mapped.content, "still here");
            assert_eq!(mapped.start_ms, 0.0);
            assert_eq!(mapped.mode, DanmakuMode::Scroll);
            assert_eq!(mapped.color, DanmakuComment::WHITE);
        }

        let time_only =
            DanmakuComment::from_api(comment(Some("12.5"), Some("x"))).expect("has content");
        assert_eq!(time_only.start_ms, 12_500.0, "the time parses alone");
        assert_eq!(time_only.mode, DanmakuMode::Scroll);
        assert_eq!(time_only.color, DanmakuComment::WHITE);

        let time_and_mode =
            DanmakuComment::from_api(comment(Some("12.5,5"), Some("x"))).expect("has content");
        assert_eq!(time_and_mode.start_ms, 12_500.0);
        assert_eq!(
            time_and_mode.mode,
            DanmakuMode::TopCenter,
            "a present mode must be honoured even without a colour"
        );
        assert_eq!(time_and_mode.color, DanmakuComment::WHITE);
    }

    #[test]
    fn comments_without_text_are_dropped() {
        for m in [None, Some(""), Some("   ")] {
            assert!(
                DanmakuComment::from_api(comment(Some("1,1,255,0"), m)).is_none(),
                "a comment that draws nothing must not reach the overlay"
            );
        }
    }

    #[test]
    fn a_non_finite_time_cannot_poison_sorting() {
        for p in ["NaN,1,255,0", "inf,1,255,0", "-inf,1,255,0"] {
            let mapped =
                DanmakuComment::from_api(comment(Some(p), Some("x"))).expect("has content");
            assert_eq!(mapped.start_ms, 0.0, "{p} must not produce a NaN start");
        }
    }

    #[test]
    fn a_negative_time_is_kept() {
        // dandanplay does not send these, but clamping would hide a broken
        // response rather than show it; the scheduler already drops comments
        // that start before zero.
        let mapped =
            DanmakuComment::from_api(comment(Some("-1,1,255,0"), Some("x"))).expect("has content");
        assert_eq!(mapped.start_ms, -1000.0);
    }

    #[test]
    fn trailing_fields_and_whitespace_are_tolerated() {
        let mapped =
            DanmakuComment::from_api(comment(Some(" 12.5 , 4 , 255 , 12345 ,extra"), Some("x")))
                .expect("has content");

        assert_eq!(mapped.start_ms, 12_500.0);
        assert_eq!(mapped.mode, DanmakuMode::BottomCenter);
        assert_eq!(mapped.color, 0x0000_00FF);
    }
}
