//! Wire-format tests. The JSON here is copied from real Jellyfin responses; if a
//! rename in this module ever drifts, these fail.

use super::*;

const ITEM: &str = r#"{
  "Name": "The Big Lebowski",
  "Id": "0f1e2d3c4b5a",
  "Type": "Movie",
  "ProductionYear": 1998,
  "CommunityRating": 8.1,
  "RunTimeTicks": 70200000000,
  "SortName": "big lebowski, the",
  "Path": "/media/movies/Big Lebowski.mkv",
  "PrimaryImageTag": "abc123",
  "BackdropImageTags": ["d1", "d2"],
  "ChildCount": 0,
  "CollectionType": "movies",
  "Status": "Continuing",
  "PremiereDate": "1998-03-06T00:00:00.0000000Z",
  "EndDate": null,
  "OfficialRating": "R",
  "Overview": "A slacker is mistaken for a millionaire.",
  "UserData": {
    "PlayedPercentage": 42.5,
    "PlaybackPositionTicks": 2400000000,
    "LastPlayedDate": "2026-01-02T03:04:05.0000000Z",
    "Played": false,
    "UnplayedItemCount": 2,
    "IsFavorite": true
  },
  "ImageTags": { "Primary": "abc123", "Logo": "logo456" },
  "ProviderIds": { "Tmdb": "115", "Imdb": "tt0118715" },
  "People": [{ "Name": "Jeff Bridges", "Id": "p1", "Role": "The Dude", "Type": "Actor" }],
  "Studios": [{ "Name": "PolyGram", "Id": "s1" }],
  "GenreItems": [{ "Name": "Comedy", "Id": 7 }],
  "ExternalUrls": [{ "Name": "IMDb", "Url": "https://www.imdb.com/title/tt0118715" }],
  "MediaSources": [{
    "Id": "ms1",
    "Name": "1080p",
    "Size": 8100000000,
    "Bitrate": 9500000,
    "Container": "mkv",
    "RunTimeTicks": 70200000000,
    "DirectStreamUrl": "/Videos/1/stream",
    "TranscodingUrl": "/Videos/1/master.m3u8",
    "LiveStreamId": "ls1",
    "ItemId": "0f1e2d3c4b5a",
    "ETag": "etag1",
    "MediaStreams": [{
      "Index": 2,
      "Type": "Subtitle",
      "Codec": "srt",
      "Language": "eng",
      "DisplayTitle": "English SRT",
      "DisplayLanguage": "English",
      "IsExternal": true,
      "IsDefault": false,
      "DeliveryUrl": "/Videos/1/2/Subtitles/3/Stream.srt",
      "Title": "English",
      "BitRate": 0,
      "AverageFrameRate": 23.976,
      "Height": 1080,
      "Width": 1920,
      "PixelFormat": "yuv420p",
      "ColorSpace": "bt709",
      "SampleRate": 48000,
      "Channels": 6,
      "ChannelLayout": "5.1",
      "BitDepth": 8
    }]
  }]
}"#;

#[test]
fn item_deserialises_against_real_payload() {
    let item: MediaItem = serde_json::from_str(ITEM).expect("decode item");
    assert_eq!(item.name, "The Big Lebowski");
    assert_eq!(item.production_year, Some(1998));
    assert_eq!(item.community_rating, Some(8.1));
    assert_eq!(item.item_type, "Movie");
    assert_eq!(item.collection_type.as_deref(), Some("movies"));
    assert_eq!(
        item.backdrop_image_tags.as_deref(),
        Some(&["d1".to_owned(), "d2".to_owned()][..])
    );
    assert_eq!(item.primary_image_tag.as_deref(), Some("abc123"));

    let user_data = item.user_data.as_ref().expect("user data");
    assert_eq!(user_data.played_percentage, Some(42.5));
    assert_eq!(user_data.unplayed_item_count, Some(2));
    assert!(user_data.is_favorite.unwrap_or(false));
    assert_eq!(item.resume_seconds(), 240.0);
    assert!(item.is_favorite());
    assert!(!item.is_played());

    assert_eq!(item.runtime_label().as_deref(), Some("1:57:00"));

    let image_tags = item.image_tags.as_ref().expect("image tags");
    assert_eq!(image_tags.primary.as_deref(), Some("abc123"));
    assert_eq!(image_tags.logo.as_deref(), Some("logo456"));
    assert_eq!(image_tags.thumb, None);

    let people = item.people.as_ref().expect("people");
    assert_eq!(people[0].role.as_deref(), Some("The Dude"));

    // Jellyfin sends studio/genre ids as strings, but numeric ids appear too.
    let studios = item.studios.as_ref().expect("studios");
    assert_eq!(studios[0].id, IdType::String("s1".to_owned()));
    let genres = item.genres.as_ref().expect("genres");
    assert_eq!(genres[0].id, IdType::Int(7));
    assert_eq!(genres[0].id.to_string(), "7");

    let source = &item.media_sources.as_ref().expect("media sources")[0];
    assert_eq!(
        source.transcoding_url.as_deref(),
        Some("/Videos/1/master.m3u8")
    );
    assert_eq!(source.live_stream_id.as_deref(), Some("ls1"));
    assert_eq!(source.etag.as_deref(), Some("etag1"));

    let subtitle = &source.media_streams[0];
    assert_eq!(subtitle.stream_type, "Subtitle");
    assert_eq!(
        subtitle.delivery_url.as_deref(),
        Some("/Videos/1/2/Subtitles/3/Stream.srt")
    );
    assert!(subtitle.is_external);
    assert_eq!(subtitle.index, 2);
    assert_eq!(subtitle.channel_layout.as_deref(), Some("5.1"));
}

#[test]
fn sparse_payload_decodes_with_defaults() {
    // A server that omits everything but the id must not fail to decode.
    let item: MediaItem = serde_json::from_str(r#"{"Id":"x"}"#).expect("decode sparse");
    assert_eq!(item.id, "x");
    assert_eq!(item.name, "");
    assert_eq!(item.run_time_ticks, None);
    assert!(item.user_data.is_none());
    assert_eq!(item.resume_seconds(), 0.0);
}

#[test]
fn list_envelope_round_trips() {
    let json = r#"{"Items":[{"Id":"a"},{"Id":"b"}],"TotalRecordCount":2}"#;
    let list: List<MediaItem> = serde_json::from_str(json).expect("decode list");
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.total_record_count, 2);
    assert!(!list.is_empty());

    let encoded = serde_json::to_string(&list).expect("encode list");
    assert!(encoded.contains("\"TotalRecordCount\":2"));
    assert!(encoded.contains("\"Items\""));
}

#[test]
fn login_response_matches_server_body() {
    let json = r#"{
      "User": {
        "Name": "li",
        "ServerId": "srv",
        "Id": "u1",
        "PrimaryImageTag": "tag",
        "Policy": { "IsAdministrator": true }
      },
      "AccessToken": "token",
      "ServerId": "srv"
    }"#;
    let login: LoginResponse = serde_json::from_str(json).expect("decode login");
    assert_eq!(login.access_token, "token");
    assert_eq!(login.user.id, "u1");
    assert_eq!(login.user.primary_image_tag.as_deref(), Some("tag"));
    assert!(login.user.policy.is_administrator);
}

#[test]
fn segment_type_is_open_ended() {
    let json = r#"{"Items":[
        {"Type":"Intro","StartTicks":0,"EndTicks":1500000000},
        {"Type":"SomethingNew","StartTicks":10,"EndTicks":20}
    ]}"#;
    let segments: MediaSegmentList = serde_json::from_str(json).expect("decode segments");
    assert_eq!(segments.items[0].segment_type, MediaSegmentType::Intro);
    // Unknown server-side kinds must not fail the decode.
    assert_eq!(segments.items[1].segment_type, MediaSegmentType::Other);
    assert!((segments.items[0].end_seconds() - 150.0).abs() < f64::EPSILON);
}

#[test]
fn playback_info_exposes_transcoding_url() {
    let json = r#"{
      "MediaSources": [{ "Id": "ms1", "TranscodingUrl": "/Videos/1/master.m3u8" }],
      "PlaySessionId": "ps1"
    }"#;
    let info: PlaybackInfo = serde_json::from_str(json).expect("decode playback info");
    assert_eq!(info.play_session_id.as_deref(), Some("ps1"));
    assert_eq!(
        info.media_sources[0].transcoding_url.as_deref(),
        Some("/Videos/1/master.m3u8")
    );
}

#[test]
fn remote_search_request_encodes_pascal_case() {
    let mut provider_ids = std::collections::HashMap::new();
    provider_ids.insert("Tmdb".to_owned(), "115".to_owned());
    let search = SearchInfo {
        name: Some("Big Lebowski".to_owned()),
        year: Some(1998),
        provider_ids,
    };

    let info = RemoteSearchInfo {
        item_id: "i1".to_owned(),
        search_info: search,
    };
    let encoded = serde_json::to_value(&info).expect("encode search");
    assert_eq!(encoded["ItemId"], "i1");
    assert_eq!(encoded["SearchInfo"]["Name"], "Big Lebowski");
    assert_eq!(encoded["SearchInfo"]["ProviderIds"]["Tmdb"], "115");
}

#[test]
fn activity_and_tasks_decode() {
    let logs: ActivityLogs =
        serde_json::from_str(r#"{"Items":[{"Name":"Login","Date":"2026-01-02T03:04:05Z"}]}"#)
            .expect("decode activity");
    assert_eq!(logs.items[0].name, "Login");

    let tasks: Vec<ScheduledTask> = serde_json::from_str(
        r#"[{"Name":"Scan","State":"Idle","Id":"t1","Description":"d",
             "LastExecutionResult":{"StartTimeUtc":"2026-01-01T00:00:00Z",
                                    "EndTimeUtc":"2026-01-01T00:01:00Z","Status":"Completed"}}]"#,
    )
    .expect("decode tasks");
    assert_eq!(tasks[0].state, "Idle");
    let last = tasks[0]
        .last_execution_result
        .as_ref()
        .expect("last result");
    assert_eq!(last.status, "Completed");
}

#[test]
fn filters_and_missing_episodes_decode() {
    let filters: FilterList = serde_json::from_str(
        r#"{"Items":[{"Name":"Comedy","Id":"g1"},{"Name":"Drama"}],"TotalRecordCount":2}"#,
    )
    .expect("decode filters");
    assert_eq!(filters.items[0].id.as_deref(), Some("g1"));
    assert_eq!(filters.items[1].id, None);

    let missing: MissingEpisodesList = serde_json::from_str(
        r#"{"TotalRecordCount":1,"Items":[{"Name":"S01E03","IndexNumber":3,
             "ParentIndexNumber":1,"Overview":"o","PremiereDate":"2020-01-01T00:00:00Z"}]}"#,
    )
    .expect("decode missing");
    assert_eq!(missing.items[0].index_number, Some(3));
}
