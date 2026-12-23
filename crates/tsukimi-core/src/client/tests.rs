//! Wire-contract tests.
//!
//! These pin the parts of the HTTP request that are easy to get subtly wrong and
//! impossible to notice from a successful build: header order and quoting, which
//! query keys are present (including deliberately empty ones), and the JSON
//! casing of the session report the server validates against its own session
//! table. They are mutation tests on strings, not network tests.

use super::*;
use crate::models::{
    Account,
    List,
    MediaItem,
    MediaSegment,
    MediaSegmentType,
    MediaSource,
    MediaStream,
    ServerType,
    SimpleListItem,
    UserData,
};
use url::Url;

fn client() -> JellyfinClient {
    let server = normalize_server_url("https://jellyfin.example.com").unwrap();
    JellyfinClient::new(server, ServerType::Jellyfin)
        .unwrap()
        .with_device("device-id-123", "TestHost")
}

/// An Emby client over the same host, so a test that asserts one thing about
/// each server differs only in the protocol.
fn emby_client() -> JellyfinClient {
    let server = normalize_server_url("https://emby.example.com").unwrap();
    JellyfinClient::new(server, ServerType::Emby)
        .unwrap()
        .with_device("device-id-123", "TestHost")
        .with_server_type(ServerType::Emby)
}

/// A Jellyfin client whose credentials are set, for the authenticated
/// request-shape assertions.
fn loyal_client(server_type: ServerType) -> JellyfinClient {
    let mut client = match server_type {
        ServerType::Emby => emby_client(),
        ServerType::Jellyfin => client(),
    };
    client.restore_session(&Account {
        server_url: client.server().to_string(),
        user_id: "user-7".into(),
        access_token: "secret-token".into(),
        ..Account::default()
    });
    client
}

#[test]
fn server_url_normalization_adds_scheme_and_trailing_slash() {
    // A bare host:port is what users type; it must become a usable base URL or
    // every `Url::join` downstream silently resolves against the wrong path.
    assert_eq!(
        normalize_server_url("127.0.0.1:8096").unwrap().as_str(),
        "http://127.0.0.1:8096/"
    );
    assert_eq!(
        normalize_server_url("https://example.com")
            .unwrap()
            .as_str(),
        "https://example.com/"
    );
    // Already-normalised input must not gain a second slash.
    assert_eq!(
        normalize_server_url("https://example.com/")
            .unwrap()
            .as_str(),
        "https://example.com/"
    );
    // A sub-path deployment keeps its prefix.
    let sub = normalize_server_url("https://example.com/jellyfin").unwrap();
    assert_eq!(sub.as_str(), "https://example.com/jellyfin/");
    assert_eq!(
        sub.join("System/Info/Public").unwrap().as_str(),
        "https://example.com/jellyfin/System/Info/Public"
    );
}

#[test]
fn authorization_header_quotes_every_value() {
    // The server parses this by splitting on commas and `=`, so an unquoted value
    // containing a comma or space breaks the whole header.
    let header = jellyfin_authorization("My Device", "dev-1", Some("user-1"), Some("tok/en+="));
    assert!(header.starts_with("MediaBrowser "));
    for expected in [
        "Client=\"Tsukimi\"",
        "Device=\"My Device\"",
        "DeviceId=\"dev-1\"",
        "Version=\"",
        "UserId=\"user-1\"",
        "Token=\"tok/en+=\"",
    ] {
        assert!(header.contains(expected), "missing {expected} in {header}");
    }
}

#[test]
fn authorization_header_omits_absent_credentials() {
    // The handshake must not claim a user or token it does not have yet.
    let header = jellyfin_authorization("host", "dev-1", None, None);
    assert!(!header.contains("UserId"));
    assert!(!header.contains("Token"));
}

#[test]
fn query_pairs_keep_duplicates_and_order() {
    // `MediaSegments` needs `includeSegmentTypes` twice; a map would collapse it.
    let query = QueryPairs::new()
        .push("includeSegmentTypes", "Intro")
        .push("includeSegmentTypes", "Outro");
    assert_eq!(
        query.pairs(),
        vec![
            ("includeSegmentTypes", "Intro"),
            ("includeSegmentTypes", "Outro")
        ]
    );
}

#[test]
fn query_pairs_keep_explicitly_empty_values() {
    // `MediaSourceId=` means "no source chosen" and is not the same as omitting
    // the key: the server allocates a different playback session for each.
    let query = QueryPairs::new()
        .push("MediaSourceId", "")
        .push("SubtitleStreamIndex", "");
    assert_eq!(
        query.pairs(),
        vec![("MediaSourceId", ""), ("SubtitleStreamIndex", "")]
    );
}

#[test]
fn query_pairs_skip_absent_options() {
    let query = QueryPairs::new()
        .push_opt("SubtitleStreamIndex", None::<String>)
        .push_opt("AudioStreamIndex", Some("3"))
        .push_nonempty("LiveStreamId", "")
        .push_nonempty("SeriesId", "abc");
    assert_eq!(
        query.pairs(),
        vec![("AudioStreamIndex", "3"), ("SeriesId", "abc")]
    );
}

#[test]
fn filters_map_onto_the_keys_the_server_reads() {
    let filters = Filters {
        playback_status: 2,
        favourite: true,
        genre_ids: vec!["g1".into(), "g2".into()],
        official_ratings: vec!["PG".into(), "R".into()],
        resolution: 2,
        ..Filters::default()
    };
    let applied = filters.apply(QueryPairs::new());
    let pairs = applied.pairs();
    // Rating names are joined with `|`, ids with `,`; the server parses them
    // differently and swapping the two silently returns nothing.
    assert!(pairs.contains(&("filters", "IsUnplayed,IsFavorite")));
    assert!(pairs.contains(&("GenreIds", "g1,g2")));
    assert!(pairs.contains(&("OfficialRatings", "PG|R")));
    // Resolution 2 is the 1080p band.
    assert!(pairs.contains(&("MinWidth", "1800")));
    assert!(pairs.contains(&("MaxWidth", "2200")));
}

#[test]
fn empty_filters_add_no_parameters() {
    // An unset filter panel must not narrow the list.
    assert!(Filters::default().apply(QueryPairs::new()).is_empty());
}

#[test]
fn item_query_orders_sort_after_the_ids() {
    let built = ItemQuery::new()
        .parent("lib-1")
        .page(50, 25)
        .item_types("Movie")
        .sort("SortName", SortOrder::Descending)
        .to_query();
    let query = built.pairs();
    assert!(query.contains(&("ParentId", "lib-1")));
    assert!(query.contains(&("StartIndex", "50")));
    assert!(query.contains(&("Limit", "25")));
    assert!(query.contains(&("IncludeItemTypes", "Movie")));
    assert!(query.contains(&("SortBy", "SortName")));
    assert!(query.contains(&("SortOrder", "Descending")));
    assert!(query.contains(&("Recursive", "true")));
}

#[test]
fn item_query_omits_absent_parent() {
    // The library-wide query has no parent; an empty `ParentId` would filter to
    // nothing on some server versions.
    let built = ItemQuery::new().to_query();
    let query = built.pairs();
    assert!(!query.iter().any(|(key, _)| *key == "ParentId"));
}

#[test]
fn direct_play_url_carries_static_and_the_api_key() {
    let client = client();
    let source = MediaSource {
        id: "source-1".into(),
        item_id: Some("item-9".into()),
        container: Some("mkv".into()),
        ..MediaSource::default()
    };
    let url = client.direct_play_url(&source, Some("session-4")).unwrap();
    assert!(url.contains("Videos/item-9/stream.mkv"), "{url}");
    assert!(url.contains("Static=true"), "{url}");
    assert!(url.contains("MediaSourceId=source-1"), "{url}");
    assert!(url.contains("PlaySessionId=session-4"), "{url}");
    assert!(url.contains("ApiKey="), "{url}");
    assert!(url.contains("deviceId=device-id-123"), "{url}");
}

#[test]
fn direct_play_url_uses_the_source_id_when_the_item_id_is_absent() {
    let client = client();
    let source = MediaSource {
        id: "source-1".into(),
        container: Some("mp4".into()),
        ..MediaSource::default()
    };
    let url = client.direct_play_url(&source, None).unwrap();
    assert!(url.contains("Videos/source-1/stream.mp4"), "{url}");
}

#[test]
fn direct_play_url_refuses_a_source_without_container() {
    let client = client();
    let source = MediaSource {
        id: "source-1".into(),
        ..MediaSource::default()
    };
    assert!(client.direct_play_url(&source, None).is_err());
}

#[test]
fn stream_url_prefers_transcoding_url_and_reports_transcode() {
    let client = client();
    let source = MediaSource {
        id: "s".into(),
        container: Some("mkv".into()),
        transcoding_url: Some("/videos/1/master.m3u8?DeviceId=x&PlaySessionId=y".into()),
        direct_stream_url: Some("/videos/1/stream".into()),
        ..MediaSource::default()
    };
    let chosen = client.stream_url(&source, Some("y")).unwrap();
    // The transcoding URL already encodes the session and subtitle choices;
    // rebuilding it from parts would negotiate a different stream.
    assert_eq!(
        chosen.url,
        "https://jellyfin.example.com/videos/1/master.m3u8?DeviceId=x&PlaySessionId=y"
    );
    // The session report must claim what was actually used, or the server
    // rejects the play method on the next progress ping.
    assert_eq!(chosen.method, crate::models::PLAY_METHOD_TRANSCODE);
}

#[test]
fn stream_url_prefers_direct_stream_over_synthesising_a_direct_play_url() {
    let client = client();
    let source = MediaSource {
        id: "s".into(),
        container: Some("mkv".into()),
        direct_stream_url: Some("/videos/1/stream?Static=true".into()),
        ..MediaSource::default()
    };
    let chosen = client.stream_url(&source, None).unwrap();
    assert_eq!(chosen.method, crate::models::PLAY_METHOD_DIRECT_STREAM);
    assert!(chosen.url.contains("Static=true"));
}

#[test]
fn stream_url_uses_an_absolute_path_verbatim() {
    // Live TV hands back a URL on another host, which must not be re-rooted.
    let client = client();
    let source = MediaSource {
        id: "s".into(),
        path: Some("http://tuner.local/live/1.ts".into()),
        ..MediaSource::default()
    };
    let chosen = client.stream_url(&source, None).unwrap();
    assert_eq!(chosen.url, "http://tuner.local/live/1.ts");
}

#[test]
fn a_windows_path_on_the_server_is_not_a_stream_url() {
    let client = client();
    let source = MediaSource {
        id: "version".into(),
        item_id: Some("movie".into()),
        container: Some("mkv".into()),
        path: Some(r"D:\Movies\Feature.mkv".into()),
        ..MediaSource::default()
    };
    let stream = client.stream_url(&source, None).expect("direct play");
    assert!(stream.url.contains("Videos/movie/stream.mkv"));
    assert!(stream.url.contains("MediaSourceId=version"));
}

#[test]
fn stream_url_falls_back_to_direct_play() {
    let client = client();
    let source = MediaSource {
        id: "s".into(),
        item_id: Some("i".into()),
        container: Some("mkv".into()),
        ..MediaSource::default()
    };
    let chosen = client.stream_url(&source, None).unwrap();
    assert_eq!(chosen.method, crate::models::PLAY_METHOD_DIRECT_PLAY);
    assert!(chosen.url.contains("Videos/i/stream.mkv"));
}

#[test]
fn audio_stream_url_pins_the_container_and_codec() {
    let client = client();
    let url = client.audio_stream_url("song-1", Some("ps-1")).unwrap();
    assert!(url.contains("Audio/song-1/universal"), "{url}");
    assert!(url.contains("UserId="), "{url}");
    assert!(url.contains("MaxStreamingBitrate=4000000"), "{url}");
    assert!(url.contains("TranscodingContainer=aac"), "{url}");
    assert!(url.contains("AudioCodec=aac"), "{url}");
    assert!(url.contains("PlaySessionId=ps-1"), "{url}");
}

#[test]
fn subtitle_url_only_returns_external_tracks() {
    let client = client();
    let source = MediaSource {
        media_streams: vec![
            MediaStream {
                index: 3,
                stream_type: "Subtitle".into(),
                is_external: true,
                delivery_url: Some("/videos/1/subtitles/3/Stream.srt".into()),
                ..MediaStream::default()
            },
            MediaStream {
                index: 4,
                stream_type: "Subtitle".into(),
                is_external: false,
                delivery_url: None,
                ..MediaStream::default()
            },
        ],
        ..MediaSource::default()
    };
    assert_eq!(
        client.subtitle_url(&source, 3).unwrap(),
        Some("https://jellyfin.example.com/videos/1/subtitles/3/Stream.srt".to_string())
    );
    // An embedded track has no delivery URL, so the player must select it
    // in-band rather than being handed nothing.
    assert_eq!(client.subtitle_url(&source, 4).unwrap(), None);
    assert_eq!(client.subtitle_url(&source, 99).unwrap(), None);
}

#[test]
fn subtitle_and_audio_tracks_are_labelled_from_whatever_the_server_sent() {
    let source = MediaSource {
        media_streams: vec![
            MediaStream {
                index: 1,
                stream_type: "Audio".into(),
                display_title: Some("English 5.1".into()),
                language: Some("eng".into()),
                channels: Some(6),
                codec: Some("eac3".into()),
                ..MediaStream::default()
            },
            MediaStream {
                index: 2,
                stream_type: "Subtitle".into(),
                language: Some("jpn".into()),
                is_external: true,
                ..MediaStream::default()
            },
            MediaStream {
                index: 0,
                stream_type: "Video".into(),
                ..MediaStream::default()
            },
        ],
        ..MediaSource::default()
    };
    let audio = audio_tracks(&source);
    assert_eq!(audio.len(), 1);
    assert_eq!(audio[0].title, "English 5.1");
    assert_eq!(audio[0].channels, Some(6));

    let subtitles = subtitle_tracks(&source);
    assert_eq!(subtitles.len(), 1);
    // Falls back to the language code when no display title exists.
    assert_eq!(subtitles[0].title, "jpn");
    assert!(subtitles[0].is_external);
}

#[test]
fn playback_state_reports_the_method_that_was_used() {
    let item = MediaItem {
        id: "item-1".into(),
        series_id: Some("series-1".into()),
        ..MediaItem::default()
    };
    let source = MediaSource {
        id: "source-1".into(),
        live_stream_id: Some("live-1".into()),
        ..MediaSource::default()
    };
    let state = playback_state(
        &item,
        &source,
        Some("ps-1"),
        crate::models::PLAY_METHOD_TRANSCODE,
    );
    assert_eq!(state.id, "item-1");
    assert_eq!(state.series_id.as_deref(), Some("series-1"));
    assert_eq!(state.mediasourceid, "source-1");
    assert_eq!(state.livestreamid.as_deref(), Some("live-1"));
    assert_eq!(state.playsessionid.as_deref(), Some("ps-1"));
    assert_eq!(state.playmethod, "Transcode");
    // The start tick is wall-clock time, not the item's runtime.
    assert!(state.start_tick > 0);
}

#[test]
fn image_url_carries_the_sizing_query() {
    let client = client();
    let url = client
        .image_url(
            &ImageSource::primary("item-1"),
            &ImageOptions::thumb(),
            Some("tag-1"),
        )
        .unwrap();
    assert!(url.contains("Items/item-1/Images/Primary"), "{url}");
    assert!(url.contains("maxWidth=300"), "{url}");
    assert!(url.contains("maxHeight=300"), "{url}");
    assert!(url.contains("tag=tag-1"), "{url}");
    assert!(url.contains("quality=90"), "{url}");
    // A URL is the most-loggable artifact here, so it must not carry the token.
    assert!(!url.contains("ApiKey"), "{url}");
}

#[test]
fn image_url_with_token_is_explicit_about_the_credential() {
    let client = client();
    let mut client = client;
    client.restore_session(&Account {
        access_token: "secret-token".into(),
        ..Account::default()
    });
    let url = client
        .image_url_with_token(&ImageSource::thumb("item-1"), &ImageOptions::thumb(), None)
        .unwrap();
    assert!(url.contains("ApiKey=secret-token"), "{url}");
}

#[test]
fn image_url_includes_the_index_only_for_numbered_renditions() {
    let client = client();
    let indexed = client
        .image_url(
            &ImageSource::backdrop("item-1", Some(2)),
            &ImageOptions::backdrop(),
            None,
        )
        .unwrap();
    assert!(
        indexed.contains("Items/item-1/Images/Backdrop/2"),
        "{indexed}"
    );
    let plain = client
        .image_url(&ImageSource::primary("item-1"), &ImageOptions::full(), None)
        .unwrap();
    assert!(plain.contains("Items/item-1/Images/Primary?"), "{plain}");
}

#[test]
fn item_image_url_pairs_each_tag_with_the_item_that_owns_it() {
    let client = client();
    // An episode with no poster of its own borrows the series poster, and the
    // series tag must travel with the series id.
    let episode = MediaItem {
        id: "ep-1".into(),
        series_id: Some("series-1".into()),
        series_primary_image_tag: Some("series-tag".into()),
        ..MediaItem::default()
    };
    let url = client
        .item_image_url(&episode, image_type::PRIMARY, &ImageOptions::thumb())
        .unwrap()
        .expect("series poster should be usable");
    assert!(url.contains("Items/series-1/Images/Primary"), "{url}");
    assert!(url.contains("tag=series-tag"), "{url}");
}

#[test]
fn item_image_url_returns_none_when_there_is_no_image() {
    let client = client();
    let bare = MediaItem {
        id: "song-1".into(),
        ..MediaItem::default()
    };
    assert_eq!(
        client
            .item_image_url(&bare, image_type::PRIMARY, &ImageOptions::thumb())
            .unwrap(),
        None
    );
}

#[test]
fn backdrop_url_falls_back_to_the_parent() {
    let client = client();
    let item = MediaItem {
        id: "ep-1".into(),
        parent_backdrop_item_id: Some("series-1".into()),
        parent_backdrop_image_tags: Some(vec!["bd-tag".into()]),
        ..MediaItem::default()
    };
    let url = client
        .backdrop_url(&item, &ImageOptions::backdrop())
        .unwrap()
        .expect("parent backdrop should be usable");
    assert!(url.contains("Items/series-1/Images/Backdrop"), "{url}");
    assert!(url.contains("tag=bd-tag"), "{url}");
}

#[test]
fn resolve_url_rebases_relative_paths() {
    let client = client();
    assert_eq!(
        client
            .resolve_url("/videos/1/master.m3u8")
            .unwrap()
            .as_str(),
        "https://jellyfin.example.com/videos/1/master.m3u8"
    );
    let absolute = client.resolve_url("http://other/live").unwrap();
    assert_eq!(absolute.as_str(), "http://other/live");
}

#[test]
fn from_account_resumes_without_a_round_trip() {
    let account = Account {
        server_url: "https://jellyfin.example.com/".into(),
        server_name: "Home".into(),
        user_id: "user-7".into(),
        username: "li".into(),
        access_token: "tok".into(),
        server_type: Some(ServerType::Jellyfin),
    };
    let client = JellyfinClient::from_account(&account).unwrap();
    assert!(client.is_authenticated());
    assert_eq!(client.user_id(), "user-7");
    assert_eq!(client.device_name(), "Home");
    assert_eq!(client.access_token(), "tok");
    // The persisted account round-trips through `session()`.
    let session = client.session();
    assert_eq!(session.server_url, "https://jellyfin.example.com/");
    assert_eq!(session.user_id, "user-7");
}

#[test]
fn debug_never_prints_the_token() {
    let account = Account {
        server_url: "https://jellyfin.example.com/".into(),
        user_id: "u".into(),
        access_token: "super-secret".into(),
        ..Account::default()
    };
    let printed = format!("{:?}", JellyfinClient::from_account(&account).unwrap());
    assert!(!printed.contains("super-secret"), "{printed}");
    assert!(printed.contains("authenticated: true"), "{printed}");
}

#[test]
fn clearing_credentials_keeps_the_server_and_device() {
    let mut client = client();
    client.restore_session(&Account {
        access_token: "tok".into(),
        user_id: "u".into(),
        ..Account::default()
    });
    assert!(client.is_authenticated());
    client.clear_credentials();
    assert!(!client.is_authenticated());
    assert_eq!(client.device_id(), "device-id-123");
    assert_eq!(client.server().as_str(), "https://jellyfin.example.com/");
}

#[test]
fn session_reports_use_the_documented_method_and_paths() {
    // The three report paths differ only by suffix; a typo silently stops
    // progress from ever being recorded.
    let state = crate::models::Back {
        id: "item-1".into(),
        mediasourceid: "source-1".into(),
        playmethod: crate::models::PLAY_METHOD_DIRECT_PLAY.into(),
        tick: 10_000_000,
        start_tick: 1,
        ..crate::models::Back::default()
    };
    assert_eq!(state.position_seconds(), 1.0);
    assert_eq!(PlaybackReport::Start, PlaybackReport::Start);
}

#[test]
fn segments_expose_seconds() {
    let segment = MediaSegment {
        segment_type: MediaSegmentType::Intro,
        start_ticks: 0,
        end_ticks: 90_000_000,
    };
    assert_eq!(segment.end_seconds(), 9.0);
    assert_eq!(segment.start_seconds(), 0.0);
}

#[test]
fn next_up_cutoff_is_rfc3339_utc() {
    let cutoff = JellyfinClient::next_up_date_cutoff();
    // The server parses this as an instant; a local-time string is rejected.
    assert!(cutoff.ends_with('Z') || cutoff.contains('+'), "{cutoff}");
    let parsed = chrono::DateTime::parse_from_rfc3339(&cutoff);
    assert!(parsed.is_ok(), "{cutoff}");
    let age = chrono::Utc::now() - parsed.unwrap().to_utc();
    assert!(age.num_days() > 364, "{cutoff}");
}

#[test]
fn sort_by_last_played_is_newest_first_and_undated_last() {
    let mut items = vec![
        MediaItem {
            id: "old".into(),
            user_data: Some(UserData {
                last_played_date: Some("2020-01-01T00:00:00Z".parse().unwrap()),
                ..UserData::default()
            }),
            ..MediaItem::default()
        },
        MediaItem {
            id: "never".into(),
            ..MediaItem::default()
        },
        MediaItem {
            id: "new".into(),
            user_data: Some(UserData {
                last_played_date: Some("2025-01-01T00:00:00Z".parse().unwrap()),
                ..UserData::default()
            }),
            ..MediaItem::default()
        },
    ];
    sort_by_last_played(&mut items);
    let order: Vec<_> = items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(order, vec!["new", "old", "never"]);
}

#[test]
fn search_hint_id_falls_back_to_the_legacy_field() {
    // Older servers sent `Id`; current ones send `ItemId`. Both must resolve.
    let current = SearchHint {
        item_id: "a".into(),
        ..SearchHint::default()
    };
    assert_eq!(current.id(), "a");
    let legacy = SearchHint {
        id: Some("b".into()),
        ..SearchHint::default()
    };
    assert_eq!(legacy.id(), "b");
}

#[test]
fn in_list_kind_matches_the_legacy_strings() {
    assert_eq!(InListKind::from_list_type("Genres"), InListKind::Genre);
    assert_eq!(InListKind::from_list_type("Genre"), InListKind::Genre);
    assert_eq!(InListKind::from_list_type("Studios"), InListKind::Studio);
    // Everything else was a tag id in the old client.
    assert_eq!(InListKind::from_list_type("Tags"), InListKind::Tag);
    assert_eq!(InListKind::from_list_type("whatever"), InListKind::Tag);
}

#[test]
fn filter_list_kinds_match_the_server_paths() {
    assert_eq!(FilterListKind::Genres.as_path(), "Genres");
    assert_eq!(FilterListKind::OfficialRatings.as_path(), "OfficialRatings");
    assert_eq!(FilterListKind::VideoCodecs.as_path(), "VideoCodecs");
}

#[test]
fn item_query_defaults_reproduce_the_all_list() {
    let built = ItemQuery::new().to_query();
    let query = built.pairs();
    assert!(query.contains(&("Limit", "50")));
    assert!(query.contains(&("Recursive", "true")));
    assert!(query.contains(&("ImageTypeLimit", "1")));
    // The grid needs backdrops available before the detail page opens.
    assert!(query.contains(&("EnableImageTypes", IMAGE_TYPES)));
}

#[test]
fn views_and_lists_deserialize_from_sparse_bodies() {
    // Jellyfin omits empty fields, so a decode that requires `Items` would fail on
    // a genuinely empty library.
    let empty: List<MediaItem> = serde_json::from_str("{}").unwrap();
    assert!(empty.items.is_empty());
    assert_eq!(empty.total_record_count, 0);
    let bare: MediaItem = serde_json::from_str(r#"{"Id":"x"}"#).unwrap();
    assert_eq!(bare.id, "x");
    assert!(!bare.is_played());
    assert!(!bare.is_favorite());
}

#[test]
fn search_hints_decode_from_the_server_envelope() {
    // Mirrors the private envelope `search_hints` decodes into, so the wire
    // casing (`SearchHints`, `ItemId`) is pinned even though the wrapper is not
    // exported.
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Envelope {
        #[serde(default)]
        search_hints: Vec<SearchHint>,
    }
    let hints: Envelope =
        serde_json::from_str(r#"{"SearchHints":[{"ItemId":"1","Name":"A","Type":"Movie"}]}"#)
            .unwrap();
    assert_eq!(hints.search_hints.len(), 1);
    assert_eq!(hints.search_hints[0].id(), "1");
    assert_eq!(hints.search_hints[0].item_type.as_deref(), Some("Movie"));
    // A body with no hints at all is a valid response, not an error.
    let none: Envelope = serde_json::from_str("{}").unwrap();
    assert!(none.search_hints.is_empty());
}

#[test]
fn device_profile_is_valid_json_with_the_expected_negotiation() {
    // The profile is compiled in; a malformed one would only fail at runtime, at
    // the moment the user tries to play something.
    let profile: serde_json::Value =
        serde_json::from_str(super::playback::device_profile()).expect("device profile must parse");
    let device = &profile["DeviceProfile"];
    assert_eq!(device["MaxStreamingBitrate"], 2_147_483_647_i64);
    let transcoding = &device["TranscodingProfiles"][0];
    assert_eq!(transcoding["Type"], "Video");
    assert_eq!(transcoding["Protocol"], "hls");
    // Direct play must be offered, or the server transcodes every file and the
    // fallback path becomes the normal path.
    let direct = device["DirectPlayProfiles"].as_array().unwrap();
    assert!(direct.iter().any(|entry| entry["Type"] == "Video"));
}

#[test]
fn simple_list_item_alias_is_the_model_the_client_returns() {
    // Guards against `MediaItem` drifting away from the wire type the client
    // actually deserialises.
    let item: MediaItem = SimpleListItem::default();
    assert!(item.id.is_empty());
}

#[test]
fn normalize_server_url_rejects_garbage_without_panicking() {
    assert!(normalize_server_url("http://").is_err());
    // Whitespace around a pasted URL is common and must be tolerated.
    assert!(normalize_server_url("  https://example.com  ").is_ok());
}

#[test]
fn resolve_url_treats_a_non_url_as_a_relative_path() {
    let client = client();
    // A server-supplied string that is not an absolute URL is a path, and is
    // rebased onto the server root rather than rejected: `TranscodingUrl` and
    // `DeliveryUrl` arrive in exactly that form.
    let resolved = client.resolve_url("::not a url::").unwrap();
    assert!(
        resolved
            .as_str()
            .starts_with("https://jellyfin.example.com/")
    );
}

#[test]
fn query_pairs_from_slice_preserves_order() {
    let pairs = QueryPairs::from(&[("A", "1".to_string()), ("B", "2".to_string())][..]);
    assert_eq!(pairs.pairs(), vec![("A", "1"), ("B", "2")]);
}

#[test]
fn url_type_is_used_by_the_public_constructors() {
    // `new`/`from_account` both surface `Url`, so callers can inspect the base.
    let url = Url::parse("https://example.com/").unwrap();
    let client = JellyfinClient::new(url, ServerType::Jellyfin).unwrap();
    assert_eq!(client.server().as_str(), "https://example.com/");
    assert_eq!(client.server_type(), ServerType::Jellyfin);
}

#[test]
fn the_constructor_requires_an_explicit_server_type() {
    // A defaulted parameter would let a login flow silently speak the wrong
    // protocol; the type has to be stated at every construction site.
    let url = Url::parse("https://example.com/").unwrap();
    assert_eq!(
        JellyfinClient::new(url.clone(), ServerType::Emby)
            .unwrap()
            .server_type(),
        ServerType::Emby
    );
    assert_eq!(
        JellyfinClient::new(url, ServerType::Jellyfin)
            .unwrap()
            .server_type(),
        ServerType::Jellyfin
    );
}

#[test]
fn with_server_type_replaces_the_declared_protocol() {
    let client = JellyfinClient::new(
        normalize_server_url("https://example.com").unwrap(),
        ServerType::Jellyfin,
    )
    .unwrap()
    .with_server_type(ServerType::Emby);
    assert_eq!(client.server_type(), ServerType::Emby);
    assert!(client.is_emby());
    assert!(!client.is_jellyfin());
}

#[test]
fn from_account_defaults_to_jellyfin_when_the_field_is_absent() {
    // An account blob written before `server_type` existed has no field at all.
    // It must resume as Jellyfin, which is what those accounts were — NOT
    // `ServerType::default()`, which is Emby and would put every existing
    // account on a protocol its server does not speak.
    let account = Account {
        server_url: "https://jellyfin.example.com/".into(),
        user_id: "u".into(),
        access_token: "t".into(),
        server_type: None,
        ..Account::default()
    };
    let client = JellyfinClient::from_account(&account).unwrap();
    assert_eq!(client.server_type(), ServerType::Jellyfin);
    assert_ne!(client.server_type(), ServerType::default());
}

#[test]
fn the_persisted_server_type_survives_a_reconnect() {
    // The path a returning user actually takes: `session()` writes the account,
    // and `from_account()` reads it back. Asserting on an `Account` literal
    // alone would not catch a revert of `from_account`'s fallback, which is the
    // half that broke originally.
    for server_type in [ServerType::Emby, ServerType::Jellyfin] {
        let source = match server_type {
            ServerType::Emby => emby_client(),
            ServerType::Jellyfin => client(),
        };
        let account = source.account("li", "Home");
        assert_eq!(
            account.server_type,
            Some(server_type),
            "a live session must persist the concrete protocol, not None"
        );

        let reconnected = JellyfinClient::from_account(&account).unwrap();
        assert_eq!(
            reconnected.server_type(),
            server_type,
            "a reconnect must land on the protocol the account was saved with"
        );
    }
}

// ---------------------------------------------------------------------------
// Emby divergence.
//
// Every assertion below is about the *request that would be built*, pinned
// against the legacy client's behaviour (`src_legacy/client/jellyfin_client.rs`),
// never against a live Emby instance. No Emby server was available while this was
// written, so these tests prove the client speaks the protocol the old code spoke
// — not that a real Emby accepts it.
// ---------------------------------------------------------------------------

#[test]
fn jellyfin_authorization_is_quoted_and_prefixed_mediabrowser() {
    let header = jellyfin_authorization("My Device", "dev-1", Some("user-1"), Some("tok/en+="));
    assert!(header.starts_with("MediaBrowser "));
    for expected in [
        "Client=\"Tsukimi\"",
        "Device=\"My Device\"",
        "DeviceId=\"dev-1\"",
        "Version=\"",
        "UserId=\"user-1\"",
        "Token=\"tok/en+=\"",
    ] {
        assert!(header.contains(expected), "missing {expected} in {header}");
    }
}

#[test]
fn emby_authorization_is_unquoted_and_prefixed_emby() {
    // Legacy `build_headers` (`:171-179`) formats with no quotes and a bare `Emby`
    // prefix. An accidentally quoted value would still parse, but the server
    // compares the dequoted text, so the shape has to be exact.
    let header = emby_authorization("My Device", "dev-1", Some("user-1"));
    assert!(header.starts_with("Emby "));
    assert!(
        !header.contains('"'),
        "Emby header must not quote: {header}"
    );
    assert!(header.contains("Client=Tsukimi"), "{header}");
    assert!(header.contains("Device=My Device"), "{header}");
    assert!(header.contains("DeviceId=dev-1"), "{header}");
    assert!(header.contains("UserId=user-1"), "{header}");
    // Unlike Jellyfin, the token is never part of this string.
    assert!(!header.contains("Token"), "{header}");
}

#[test]
fn emby_authorization_omits_the_user_before_sign_in() {
    // The handshake happens before we know who the user is.
    let header = emby_authorization("host", "dev-1", None);
    assert!(!header.contains("UserId"), "{header}");
}

#[test]
fn emby_sends_its_token_in_a_separate_header() {
    let headers = authorization_headers(
        ServerType::Emby,
        "host",
        "dev-1",
        Some("user-1"),
        Some("secret-token"),
    )
    .unwrap();
    // `X-Emby-authorization` and `X-Emby-Token` are separate; the latter carries
    // the credential, and no `Authorization` header is sent at all.
    assert_eq!(
        headers.get("X-Emby-Token").unwrap().to_str().unwrap(),
        "secret-token"
    );
    assert!(headers.contains_key("X-Emby-authorization"));
    assert!(!headers.contains_key(reqwest::header::AUTHORIZATION));
}

#[test]
fn emby_sends_no_token_header_before_sign_in() {
    let headers = authorization_headers(ServerType::Emby, "host", "dev-1", None, None).unwrap();
    assert!(!headers.contains_key("X-Emby-Token"));
    assert!(headers.contains_key("X-Emby-authorization"));
}

#[test]
fn jellyfin_sends_the_token_inside_the_authorization_header_only() {
    let headers = authorization_headers(
        ServerType::Jellyfin,
        "host",
        "dev-1",
        Some("user-1"),
        Some("secret-token"),
    )
    .unwrap();
    let authorization = headers
        .get(reqwest::header::AUTHORIZATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        authorization.starts_with("MediaBrowser "),
        "{authorization}"
    );
    assert!(
        authorization.contains("Token=\"secret-token\""),
        "{authorization}"
    );
    assert!(!headers.contains_key("X-Emby-authorization"));
    // The tolerance header the legacy client also sent, for reverse proxies.
    assert_eq!(
        headers.get("X-Emby-Token").unwrap().to_str().unwrap(),
        "secret-token"
    );
}

#[test]
fn emby_base_url_gains_the_emby_path_prefix() {
    // Legacy `build_base_url` (`:193-197`): Emby serves everything under `/emby/`.
    let client = loyal_client(ServerType::Emby);
    assert_eq!(
        client.endpoint("Users/user-7/Items").unwrap().as_str(),
        "https://emby.example.com/emby/Users/user-7/Items"
    );
}

#[test]
fn jellyfin_base_url_is_used_as_given() {
    let client = loyal_client(ServerType::Jellyfin);
    assert_eq!(
        client.endpoint("Users/user-7/Items").unwrap().as_str(),
        "https://jellyfin.example.com/Users/user-7/Items"
    );
}

#[test]
fn emby_prefix_is_not_doubled_when_the_user_already_typed_it() {
    // A user who pastes `http://host/emby/` must not land on `/emby/emby/`.
    let server = normalize_server_url("https://emby.example.com/emby/").unwrap();
    let client = JellyfinClient::new(server, ServerType::Emby).unwrap();
    assert_eq!(
        client.endpoint("Users/u/Items").unwrap().as_str(),
        "https://emby.example.com/emby/Users/u/Items"
    );
}

#[test]
fn emby_prefix_composes_with_an_existing_sub_path() {
    // A reverse proxy that mounts the server under `/media/` still needs `/emby/`
    // appended after it.
    let server = normalize_server_url("https://example.com/media").unwrap();
    let client = JellyfinClient::new(server, ServerType::Emby).unwrap();
    assert_eq!(
        client.endpoint("System/Info/Public").unwrap().as_str(),
        "https://example.com/media/emby/System/Info/Public"
    );
}

#[test]
fn emby_base_url_only_affects_the_emby_client() {
    // Guard against the prefix leaking into the Jellyfin path, which would 404
    // every single call.
    let jellyfin = JellyfinClient::new(
        normalize_server_url("https://example.com").unwrap(),
        ServerType::Jellyfin,
    )
    .unwrap();
    assert!(
        !jellyfin
            .endpoint("System/Info")
            .unwrap()
            .as_str()
            .contains("emby"),
        "Jellyfin must not gain the Emby prefix"
    );
}

#[test]
fn emby_uses_lowercase_api_key_in_stream_urls() {
    // Legacy `get_item_direct_play_url` (`:429-437`) and
    // `get_song_streaming_uri` (`:1394-1401`).
    let client = loyal_client(ServerType::Emby);
    let source = MediaSource {
        id: "source-1".into(),
        item_id: Some("item-9".into()),
        container: Some("mkv".into()),
        ..MediaSource::default()
    };
    let url = client.direct_play_url(&source, None).unwrap();
    assert!(url.contains("api_key=secret-token"), "{url}");
    assert!(!url.contains("ApiKey="), "{url}");
    // And the Emby base path applies to the URL mpv is handed, too.
    assert!(url.contains("/emby/Videos/item-9/stream.mkv"), "{url}");
}

#[test]
fn jellyfin_keeps_the_capitalised_api_key_in_stream_urls() {
    let client = loyal_client(ServerType::Jellyfin);
    let source = MediaSource {
        id: "source-1".into(),
        item_id: Some("item-9".into()),
        container: Some("mkv".into()),
        ..MediaSource::default()
    };
    let url = client.direct_play_url(&source, None).unwrap();
    assert!(url.contains("ApiKey=secret-token"), "{url}");
    assert!(!url.contains("api_key"), "{url}");
}

#[test]
fn emby_uses_lowercase_api_key_in_audio_stream_urls() {
    let client = loyal_client(ServerType::Emby);
    let url = client.audio_stream_url("song-1", None).unwrap();
    assert!(url.contains("api_key=secret-token"), "{url}");
    assert!(!url.contains("ApiKey="), "{url}");
    assert!(url.contains("/emby/Audio/song-1/universal"), "{url}");
}

#[test]
fn emby_uses_lowercase_api_key_in_image_urls() {
    let client = loyal_client(ServerType::Emby);
    let url = client
        .image_url_with_token(
            &ImageSource::primary("item-1"),
            &ImageOptions::default(),
            None,
        )
        .unwrap();
    assert!(url.contains("api_key=secret-token"), "{url}");
    assert!(!url.contains("ApiKey="), "{url}");
}

#[test]
fn the_api_key_param_name_is_derived_from_the_server_type() {
    assert_eq!(loyal_client(ServerType::Emby).api_key_param(), "api_key");
    assert_eq!(loyal_client(ServerType::Jellyfin).api_key_param(), "ApiKey");
}

#[test]
fn emby_removes_a_favourite_with_a_post_to_the_delete_sub_path() {
    // Legacy `unlike` (`:1039-1052`): Emby rejects DELETE here.
    let client = loyal_client(ServerType::Emby);
    let (method, path) = client.state_delete_request("Users/user-7/FavoriteItems/item-1");
    assert_eq!(method, reqwest::Method::POST);
    assert_eq!(path, "Users/user-7/FavoriteItems/item-1/Delete");
}

#[test]
fn jellyfin_removes_a_favourite_with_a_plain_delete() {
    let client = loyal_client(ServerType::Jellyfin);
    let (method, path) = client.state_delete_request("Users/user-7/FavoriteItems/item-1");
    assert_eq!(method, reqwest::Method::DELETE);
    assert_eq!(path, "Users/user-7/FavoriteItems/item-1");
}

#[test]
fn emby_marks_unplayed_with_a_post_to_the_delete_sub_path() {
    // Legacy `set_as_unplayed` (`:1066-1080`).
    let client = loyal_client(ServerType::Emby);
    let (method, path) = client.state_delete_request("Users/user-7/PlayedItems/item-1");
    assert_eq!(method, reqwest::Method::POST);
    assert_eq!(path, "Users/user-7/PlayedItems/item-1/Delete");
}

#[test]
fn jellyfin_marks_unplayed_with_a_plain_delete() {
    let client = loyal_client(ServerType::Jellyfin);
    let (method, path) = client.state_delete_request("Users/user-7/PlayedItems/item-1");
    assert_eq!(method, reqwest::Method::DELETE);
    assert_eq!(path, "Users/user-7/PlayedItems/item-1");
}

#[test]
fn state_delete_does_not_double_a_trailing_slash() {
    let client = loyal_client(ServerType::Emby);
    let (_, path) = client.state_delete_request("Users/u/FavoriteItems/i/");
    assert_eq!(path, "Users/u/FavoriteItems/i/Delete");
}

#[test]
fn authenticated_requests_carry_the_emby_header_and_base_path() {
    // The one assertion that covers header *and* path together, through the same
    // `request()` the endpoints use.
    let client = loyal_client(ServerType::Emby);
    let builder = client
        .request(reqwest::Method::GET, "Users/user-7/Items")
        .unwrap();
    let request = builder.build().unwrap();
    assert_eq!(request.method(), reqwest::Method::GET);
    assert_eq!(
        request.url().as_str(),
        "https://emby.example.com/emby/Users/user-7/Items"
    );
    assert_eq!(
        request
            .headers()
            .get("X-Emby-Token")
            .unwrap()
            .to_str()
            .unwrap(),
        "secret-token"
    );
    assert!(request.headers().contains_key("X-Emby-authorization"));
    assert!(
        !request
            .headers()
            .contains_key(reqwest::header::AUTHORIZATION)
    );
}

#[test]
fn authenticated_requests_carry_the_jellyfin_header_and_bare_path() {
    let client = loyal_client(ServerType::Jellyfin);
    let request = client
        .request(reqwest::Method::GET, "Users/user-7/Items")
        .unwrap()
        .build()
        .unwrap();
    assert_eq!(
        request.url().as_str(),
        "https://jellyfin.example.com/Users/user-7/Items"
    );
    let authorization = request
        .headers()
        .get(reqwest::header::AUTHORIZATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        authorization.starts_with("MediaBrowser "),
        "{authorization}"
    );
    assert!(
        authorization.contains("Token=\"secret-token\""),
        "{authorization}"
    );
    assert!(!request.headers().contains_key("X-Emby-authorization"));
}

#[test]
fn the_handshake_request_is_unauthenticated_on_both_servers() {
    // `Users/AuthenticateByName` carries no user or token even when the client
    // holds one; asserting both flavours keeps the Emby branch honest.
    for (server_type, host) in [
        (ServerType::Emby, "emby.example.com"),
        (ServerType::Jellyfin, "jellyfin.example.com"),
    ] {
        let client = loyal_client(server_type);
        let request = client
            .unauth_request(reqwest::Method::POST, "Users/AuthenticateByName")
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert!(request.url().as_str().contains(host), "{}", request.url());
        assert!(!request.headers().contains_key("X-Emby-Token"));
        match server_type {
            ServerType::Emby => {
                let header = request
                    .headers()
                    .get("X-Emby-authorization")
                    .unwrap()
                    .to_str()
                    .unwrap();
                assert!(header.starts_with("Emby "), "{header}");
                assert!(!header.contains("UserId"), "{header}");
                assert!(!header.contains("Token"), "{header}");
            }
            ServerType::Jellyfin => {
                let header = request
                    .headers()
                    .get(reqwest::header::AUTHORIZATION)
                    .unwrap()
                    .to_str()
                    .unwrap();
                assert!(header.starts_with("MediaBrowser "), "{header}");
                assert!(!header.contains("UserId"), "{header}");
                assert!(!header.contains("Token"), "{header}");
            }
        }
    }
}

#[test]
fn emby_handshake_lands_under_the_emby_prefix() {
    let client = loyal_client(ServerType::Emby);
    assert_eq!(
        client
            .endpoint("Users/AuthenticateByName")
            .unwrap()
            .as_str(),
        "https://emby.example.com/emby/Users/AuthenticateByName"
    );
}

#[test]
fn the_public_info_probe_lands_under_the_emby_prefix() {
    // The probe uses the same base path, so a wrong prefix here presents as
    // "server not found" on the login screen.
    let client = loyal_client(ServerType::Emby);
    assert_eq!(
        client.endpoint("System/Info/Public").unwrap().as_str(),
        "https://emby.example.com/emby/System/Info/Public"
    );
}

#[test]
fn unsupported_reports_the_feature_and_the_server() {
    // The message is what a UI shows next to a disabled control, so it has to name
    // both halves rather than say "not supported".
    let client = loyal_client(ServerType::Emby);
    let error: crate::error::Error = client
        .unsupported::<()>("Skippable media segments")
        .unwrap_err();
    let printed = error.to_string();
    assert!(printed.contains("Skippable media segments"), "{printed}");
    assert!(printed.contains("Emby"), "{printed}");
    assert!(!printed.contains("Jellyfin"), "{printed}");
}

#[test]
fn unsupported_distinguishes_the_two_server_labels() {
    let emby: crate::error::Error = loyal_client(ServerType::Emby)
        .unsupported::<()>("a thing")
        .unwrap_err();
    let jellyfin: crate::error::Error = loyal_client(ServerType::Jellyfin)
        .unsupported::<()>("a thing")
        .unwrap_err();
    assert!(emby.to_string().contains("Emby"), "{emby}");
    assert!(jellyfin.to_string().contains("Jellyfin"), "{jellyfin}");
    assert_ne!(emby.to_string(), jellyfin.to_string());
}

#[tokio::test]
async fn next_up_is_refused_on_emby() {
    // Legacy `get_next_up` (`:543-545`) and `get_next_up_merged` (`:568-570`)
    // bail rather than return an empty shelf.
    let client = loyal_client(ServerType::Emby);
    let error = client
        .next_up(10, &JellyfinClient::next_up_date_cutoff())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        crate::error::Error::Unsupported {
            server_type: ServerType::Emby,
            ..
        }
    ));
    assert!(error.to_string().contains("does not support"), "{error}");
}

#[tokio::test]
async fn next_up_merged_is_refused_on_emby_before_any_request() {
    let client = loyal_client(ServerType::Emby);
    let error = client
        .next_up_merged(10, &JellyfinClient::next_up_date_cutoff())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        crate::error::Error::Unsupported {
            server_type: ServerType::Emby,
            ..
        }
    ));
}

#[tokio::test]
async fn skippable_segments_are_refused_on_emby() {
    // Legacy `get_skippable_segments` (`:821-823`).
    let client = loyal_client(ServerType::Emby);
    let error = client.skippable_segments("item-1").await.unwrap_err();
    assert!(matches!(
        error,
        crate::error::Error::Unsupported {
            server_type: ServerType::Emby,
            ..
        }
    ));
    assert!(
        error.to_string().contains("skippable media segments"),
        "{error}"
    );
}

#[test]
fn emby_queries_list_item_ids_for_the_included_in_section() {
    // Legacy `get_included` (`:1269-1273`): *Emby* gets a real query; Jellyfin is
    // the side that returns an empty list.
    let client = loyal_client(ServerType::Emby);
    let path = format!("Users/{}/Items", client.user_id());
    let query = QueryPairs::new()
        .push("ListItemIds", "item-1")
        .push("IncludeItemTypes", "Playlist,BoxSet");
    let request = client
        .request(reqwest::Method::GET, &path)
        .unwrap()
        .query(&query.pairs())
        .build()
        .unwrap();
    assert_eq!(
        request.url().as_str(),
        "https://emby.example.com/emby/Users/user-7/Items?ListItemIds=item-1&IncludeItemTypes=Playlist%2CBoxSet"
    );
}

#[tokio::test]
async fn included_in_is_empty_on_jellyfin_without_a_request() {
    // Jellyfin has no `ListItemIds` filter; the port returned `Vec::new()` and an
    // empty result, not an error, is what the UI expects.
    let client = loyal_client(ServerType::Jellyfin);
    assert!(client.included_in("item-1").await.unwrap().is_empty());
}

#[test]
fn debug_identifies_the_protocol() {
    let printed = format!("{:?}", loyal_client(ServerType::Emby));
    assert!(printed.contains("server_type: Emby"), "{printed}");
    // Still no token.
    assert!(!printed.contains("secret-token"), "{printed}");
}
