use super::*;
use crate::native::media::adapters::douyin::parse::{
    classify_content, is_douyin_url, is_generic_douyin_title, parse_aweme_id_from_href,
    parse_clock_ms, parse_live_doc_title, parse_live_html, parse_progress_labels, parse_share_html,
};

fn share_page_html(page: serde_json::Value) -> String {
    format!(
        "<html><head></head><body><script>window._ROUTER_DATA = {};</script></body></html>",
        page
    )
}

fn flight_html(flight: &str) -> String {
    format!(
        "<html><body><script>self.__pace_f.push([1,{}])</script></body></html>",
        serde_json::to_string(flight).unwrap()
    )
}

#[test]
fn classifies_douyin_live_and_video_urls() {
    assert!(is_douyin_url("https://www.douyin.com/?recommend=1"));
    assert!(is_douyin_url("https://live.douyin.com/77068115374"));
    assert!(is_douyin_url("https://www.iesdouyin.com/share/video/1/"));
    assert!(!is_douyin_url(
        "https://example.com/video/7723556401045735098"
    ));
    assert_eq!(
        classify_content(
            "https://www.iesdouyin.com/share/video/7723556401045735098/",
            None
        ),
        None
    );

    assert_eq!(
        classify_content("https://live.douyin.com/77068115374?foo=1", None),
        Some(DouyinContent::Live {
            web_rid: "77068115374".to_string()
        })
    );
    assert_eq!(
        classify_content(
            "https://www.douyin.com/root/live/77068115374?anchor_id=1",
            None
        ),
        Some(DouyinContent::Live {
            web_rid: "77068115374".to_string()
        })
    );
    assert_eq!(
        classify_content("https://www.douyin.com/follow/live/123456", None),
        Some(DouyinContent::Live {
            web_rid: "123456".to_string()
        })
    );
    assert_eq!(
        classify_content("https://www.douyin.com/video/7723556401045735098", None),
        Some(DouyinContent::Video {
            aweme_id: "7723556401045735098".to_string()
        })
    );
    assert_eq!(
        classify_content("https://www.douyin.com/note/7723556401045735099", None),
        Some(DouyinContent::Video {
            aweme_id: "7723556401045735099".to_string()
        })
    );
    assert_eq!(
        classify_content(
            "https://www.douyin.com/discover?modal_id=7723556401045735098&from=1",
            None
        ),
        Some(DouyinContent::Video {
            aweme_id: "7723556401045735098".to_string()
        })
    );
    assert_eq!(
        classify_content(
            "https://www.douyin.com/?recommend=1",
            Some("7718938186189147427")
        ),
        Some(DouyinContent::Video {
            aweme_id: "7718938186189147427".to_string()
        })
    );
    assert_eq!(
        classify_content("https://www.douyin.com/?recommend=1", None),
        None
    );
    assert_eq!(
        classify_content("https://www.douyin.com/?recommend=1", Some("not-a-number")),
        None
    );
    assert_eq!(
        classify_content("https://example.com/?modal_id=7723556401045735098", None),
        None
    );
}

#[test]
fn extracts_aweme_id_from_hashtag_links() {
    assert_eq!(
        parse_aweme_id_from_href(
            "https://www.douyin.com/search/%E6%B7%B7%E9%9F%B3?aweme_id=7721355741038185754&enter_from=recommend"
        ),
        Some("7721355741038185754".to_string())
    );
    assert_eq!(
        parse_aweme_id_from_href("https://www.douyin.com/video/7723556401045735098?x=1"),
        Some("7723556401045735098".to_string())
    );
    assert_eq!(
        parse_aweme_id_from_href("https://www.douyin.com/user/self?from_nav=1"),
        None
    );
    assert_eq!(parse_aweme_id_from_href("not a url"), None);
}

#[test]
fn parses_clock_labels_and_progress_pairs() {
    assert_eq!(parse_clock_ms("00:55"), Some(55_000));
    assert_eq!(parse_clock_ms("14:27"), Some(867_000));
    assert_eq!(parse_clock_ms("1:02:03"), Some(3_723_000));
    assert_eq!(parse_clock_ms("0:60"), None);
    assert_eq!(parse_clock_ms("/"), None);
    assert_eq!(parse_clock_ms("2026-12-26"), None);

    let labels: Vec<String> = ["倍速", "01:31", "/", "14:27"]
        .iter()
        .map(|value| value.to_string())
        .collect();
    assert_eq!(parse_progress_labels(&labels), Some((91_000, 867_000)));
    let combined = vec!["00:04 / 03:45".to_string()];
    assert_eq!(parse_progress_labels(&combined), Some((4_000, 225_000)));
    let missing = vec!["00:04".to_string(), "倍速".to_string()];
    assert_eq!(parse_progress_labels(&missing), None);
}

#[test]
fn parses_share_page_router_data() {
    let page = serde_json::json!({
        "loaderData": {
            "video_layout": null,
            "video_(id)/page": {
                "videoInfoRes": {
                    "item_list": [{
                        "aweme_id": "7723556401045735098",
                        "desc": "这才是大心脏选手！#陶大鹏#旅行 #全球旅行 #俄罗斯",
                        "author": { "nickname": "林闪闪" },
                        "video": {
                            "duration": 85404,
                            "cover": {
                                "url_list": [
                                    "https://p26-sign.douyinpic.com/cover.webp?x=1",
                                    "https://p5.douyinpic.com/cover2.webp"
                                ]
                            }
                        }
                    }]
                }
            }
        }
    });
    let metadata = parse_share_html(&share_page_html(page)).expect("应解析分享页数据");
    assert_eq!(
        metadata.title,
        "这才是大心脏选手！#陶大鹏#旅行 #全球旅行 #俄罗斯"
    );
    assert_eq!(metadata.author, "林闪闪");
    assert_eq!(metadata.duration_ms, 85404);
    assert_eq!(
        metadata.cover_url.as_deref(),
        Some("https://p26-sign.douyinpic.com/cover.webp?x=1")
    );
    assert_eq!(metadata.aweme_id.as_deref(), Some("7723556401045735098"));
    assert!(!metadata.live);
    assert_eq!(metadata.artist_line(), "@林闪闪");
    assert_eq!(metadata.live_label(), "");
}

#[test]
fn parses_share_page_image_post_cover_fallback() {
    let page = serde_json::json!({
        "loaderData": {
            "note_(id)/page": {
                "item_list": [{
                    "aweme_id": "7723556401045735100",
                    "desc": "今日份图文",
                    "author": { "nickname": "摄影日记" },
                    "video": { "duration": 0 },
                    "images": [
                        { "url_list": ["https://p3.douyinpic.com/img1.jpeg"] }
                    ]
                }]
            }
        }
    });
    let metadata = parse_share_html(&share_page_html(page)).expect("应解析图文分享页");
    assert_eq!(metadata.title, "今日份图文");
    assert_eq!(metadata.author, "摄影日记");
    assert_eq!(
        metadata.cover_url.as_deref(),
        Some("https://p3.douyinpic.com/img1.jpeg")
    );
    assert_eq!(metadata.duration_ms, 0);
}

#[test]
fn parses_live_page_flight_room_info() {
    let room_info = serde_json::json!({
        "room": {
            "id_str": "7723616800155405106",
            "status": 2,
            "title": "欢迎来到北影鱼昆分院，萌新12变操练欢迎来玩！",
            "user_count_str": "8",
            "cover": {
                "url_list": [
                    "https://p3-webcast-sign.douyinpic.com/webcast-cover/7685933654689876782.image?biz_tag=app_6383_webcast&from=webcast.room.pack"
                ]
            }
        },
        "anchor": { "nickname": "鱼昆鱼昆" },
        "web_rid": "77068115374"
    });
    // 真实页面会先出现空的 roomStore.roomInfo，解析器应跳过并找到真正有数据的 roomInfo。
    let empty = flight_html("d:[\"$\",null,{\"roomStore\":{\"roomInfo\":{}}}]");
    let full = flight_html(&format!(
        "d:[\"$\",null,{{\"roomStore\":{{\"roomInfo\":{}}}}}]",
        room_info
    ));
    let html = format!("{empty}<script>/* filler */</script>{full}");
    let metadata = parse_live_html(&html).expect("应解析直播 roomInfo");
    assert_eq!(
        metadata.title,
        "欢迎来到北影鱼昆分院，萌新12变操练欢迎来玩！"
    );
    assert_eq!(metadata.author, "鱼昆鱼昆");
    assert_eq!(metadata.live_viewers.as_deref(), Some("8"));
    assert_eq!(metadata.live_status.as_deref(), Some("直播中"));
    assert_eq!(metadata.web_rid.as_deref(), Some("77068115374"));
    assert!(metadata.live);
    assert_eq!(
        metadata.cover_url.as_deref(),
        Some("https://p3-webcast-sign.douyinpic.com/webcast-cover/7685933654689876782.image?biz_tag=app_6383_webcast&from=webcast.room.pack")
    );
    assert_eq!(metadata.artist_line(), "鱼昆鱼昆 · 8人观看");
    assert_eq!(metadata.live_label(), "直播中 · 8人观看");
}

#[test]
fn parses_live_page_ended_status_and_escaped_fallback() {
    let room_info = serde_json::json!({
        "room": { "title": "已结束的直播", "status": 4, "user_count_str": "0" },
        "anchor": { "nickname": "主播甲" },
        "web_rid": "123456"
    });
    let flight = format!("d:[\"$\",null,{{\"roomInfo\":{}}}]", room_info);
    let metadata = parse_live_html(&flight_html(&flight)).expect("应解析已结束直播");
    assert!(metadata.live);
    assert_eq!(metadata.live_status.as_deref(), Some("直播已结束"));
    assert_eq!(metadata.artist_line(), "主播甲 · 直播已结束");
    assert_eq!(metadata.live_label(), "直播已结束");

    // 未经 flight 解码的原始转义 HTML 也支持兜底解析。
    let raw_json =
        serde_json::to_string(&serde_json::json!({ "roomStore": { "roomInfo": room_info } }))
            .unwrap();
    let escaped = raw_json.replace('"', "\\\"");
    let raw_html = format!("<script>var s = \"{escaped}\";</script>");
    let raw_metadata = parse_live_html(&raw_html).expect("原始转义 JSON 应可兜底解析");
    assert_eq!(raw_metadata.title, "已结束的直播");
    assert_eq!(raw_metadata.author, "主播甲");
}

#[test]
fn parses_live_doc_title_and_generic_titles() {
    assert_eq!(
        parse_live_doc_title("鱼昆鱼昆的抖音直播间 - 抖音直播"),
        Some(("鱼昆鱼昆".to_string(), "鱼昆鱼昆的直播间".to_string()))
    );
    assert_eq!(
        parse_live_doc_title("小七的直播间 - 抖音直播"),
        Some(("小七".to_string(), "小七的直播间".to_string()))
    );
    assert_eq!(parse_live_doc_title("抖音-记录美好生活"), None);
    assert!(is_generic_douyin_title("抖音-记录美好生活"));
    assert!(is_generic_douyin_title("抖音"));
    assert!(is_generic_douyin_title("抖音直播"));
    assert!(!is_generic_douyin_title("这才是大心脏选手！ - 抖音"));
}

#[test]
fn formats_metadata_artist_line_and_live_label() {
    let mut metadata = DouyinMetadata {
        author: "林闪闪".to_string(),
        live: false,
        ..Default::default()
    };
    assert_eq!(metadata.artist_line(), "@林闪闪");
    metadata.author = "@已有at".to_string();
    assert_eq!(metadata.artist_line(), "@已有at");
    metadata.author.clear();
    assert_eq!(metadata.artist_line(), "抖音");

    let live = DouyinMetadata {
        author: "鱼昆鱼昆".to_string(),
        live: true,
        live_status: Some("直播中".to_string()),
        live_viewers: Some("8".to_string()),
        ..Default::default()
    };
    assert_eq!(live.artist_line(), "鱼昆鱼昆 · 8人观看");
    assert_eq!(live.live_label(), "直播中 · 8人观看");

    let ended = DouyinMetadata {
        author: "鱼昆鱼昆".to_string(),
        live: true,
        live_status: Some("直播已结束".to_string()),
        live_viewers: Some("8".to_string()),
        ..Default::default()
    };
    assert_eq!(ended.artist_line(), "鱼昆鱼昆 · 直播已结束");
    assert_eq!(ended.live_label(), "直播已结束");

    let bare = DouyinMetadata {
        live: true,
        live_status: Some("直播中".to_string()),
        ..Default::default()
    };
    assert_eq!(bare.artist_line(), "抖音直播");
    assert_eq!(bare.live_label(), "直播中");
}

#[test]
fn parses_bridge_state_json_from_injected_script() {
    let video_json = serde_json::json!({
        "source": "winx-douyin",
        "url": "https://www.douyin.com/?recommend=1",
        "title": "抖音-记录美好生活",
        "awemeId": "7718938186189147427",
        "author": "小七动漫",
        "authorSecUid": "MS4wLjABAAAAypaEzNMiRdSCMFn4kTfINvnINteIO4I8E2ViGrXVxJQ",
        "desc": "【国之护航】P1-5:十万护航成功撤离！",
        "cover": "https://p26.douyinpic.com/cover.webp",
        "playing": true,
        "positionMs": 91_000,
        "durationMs": 867_000,
        "live": false,
        "liveViewers": ""
    });
    let state = DouyinBridgeState::from_json(&video_json).expect("应解析桥接状态");
    assert!(state.playing);
    assert_eq!(state.position_ms, 91_000);
    assert_eq!(state.duration_ms, 867_000);
    assert_eq!(
        state.author_sec_uid.as_deref(),
        Some("MS4wLjABAAAAypaEzNMiRdSCMFn4kTfINvnINteIO4I8E2ViGrXVxJQ")
    );
    let content = state.content().expect("推荐流应使用 awemeId 提示分类");
    assert_eq!(
        content,
        DouyinContent::Video {
            aweme_id: "7718938186189147427".to_string()
        }
    );
    let hints = state.hints();
    assert_eq!(
        hints.author_sec_uid.as_deref(),
        Some("MS4wLjABAAAAypaEzNMiRdSCMFn4kTfINvnINteIO4I8E2ViGrXVxJQ")
    );
    let metadata = metadata_from_hints(&content, &hints);
    assert_eq!(metadata.title, "【国之护航】P1-5:十万护航成功撤离！");
    assert_eq!(metadata.author, "小七动漫");
    assert_eq!(metadata.artist_line(), "@小七动漫");
    assert_eq!(metadata.duration_ms, 867_000);
    assert_eq!(
        metadata.cover_url.as_deref(),
        Some("https://p26.douyinpic.com/cover.webp")
    );

    let live_json = serde_json::json!({
        "source": "winx-douyin",
        "url": "https://live.douyin.com/77068115374",
        "title": "鱼昆鱼昆的抖音直播间 - 抖音直播",
        "awemeId": "",
        "author": "鱼昆鱼昆",
        "desc": "",
        "cover": "https://p26.douyinpic.com/live.png",
        "playing": true,
        "positionMs": 0,
        "durationMs": 0,
        "live": true,
        "liveViewers": "8"
    });
    let live_state = DouyinBridgeState::from_json(&live_json).expect("应解析直播桥接状态");
    let live_content = live_state.content().expect("直播 URL 应分类为直播");
    assert!(live_content.is_live());
    let live_metadata = metadata_from_hints(&live_content, &live_state.hints());
    assert!(live_metadata.live);
    assert_eq!(live_metadata.live_viewers.as_deref(), Some("8"));
    assert_eq!(live_metadata.artist_line(), "鱼昆鱼昆 · 8人观看");
    assert_eq!(live_metadata.live_label(), "直播中 · 8人观看");

    let non_douyin = serde_json::json!({
        "source": "winx-douyin",
        "url": "https://example.com/",
        "title": "Example",
        "playing": false,
        "positionMs": 0,
        "durationMs": 0
    });
    let other_state = DouyinBridgeState::from_json(&non_douyin).unwrap();
    assert!(other_state.content().is_none());

    assert!(DouyinBridgeState::from_json(&serde_json::json!({
        "source": "other", "url": "https://www.douyin.com/"
    }))
    .is_none());
    assert!(DouyinBridgeState::from_json(&serde_json::json!({
        "source": "winx-douyin", "url": ""
    }))
    .is_none());
}

#[test]
fn hints_fall_back_to_live_doc_title_and_generic_video_title() {
    let live_content = DouyinContent::Live {
        web_rid: "77068115374".to_string(),
    };
    let hints = DouyinHints {
        document_title: "鱼昆鱼昆的抖音直播间 - 抖音直播".to_string(),
        ..Default::default()
    };
    let metadata = metadata_from_hints(&live_content, &hints);
    assert_eq!(metadata.author, "鱼昆鱼昆");
    assert_eq!(metadata.title, "鱼昆鱼昆的直播间");
    assert_eq!(metadata.live_status.as_deref(), Some("直播中"));

    let video_content = DouyinContent::Video {
        aweme_id: "7718938186189147427".to_string(),
    };
    let hints = DouyinHints {
        document_title: "抖音-记录美好生活".to_string(),
        ..Default::default()
    };
    let metadata = metadata_from_hints(&video_content, &hints);
    assert_eq!(metadata.title, "抖音视频");
    assert_eq!(metadata.artist_line(), "抖音");
}

#[test]
fn media_service_returns_cached_cover_and_respects_failure_backoff() {
    let mut service = DouyinMediaService::new();
    let content = DouyinContent::Video {
        aweme_id: "7723556401045735098".to_string(),
    };
    let key = content.key();
    let hints = DouyinHints::default();
    let now = Instant::now();
    service
        .tx
        .send(FetchResult {
            key: key.clone(),
            metadata: Some(DouyinMetadata {
                title: "这才是大心脏选手！".to_string(),
                author: "林闪闪".to_string(),
                cover_url: Some("https://p26.douyinpic.com/cover.webp".to_string()),
                duration_ms: 85_404,
                aweme_id: Some("7723556401045735098".to_string()),
                ..Default::default()
            }),
            cover: Some(Arc::from(vec![1u8, 2, 3, 4])),
            cover_source_url: Some("https://p26.douyinpic.com/cover.webp".to_string()),
            cover_attempted: true,
            cover_succeeded: true,
            finished_at: now,
        })
        .unwrap();
    let synced = service.sync(&content, &hints);
    let metadata = synced.metadata.expect("应返回缓存元数据");
    assert_eq!(metadata.title, "这才是大心脏选手！");
    assert_eq!(metadata.duration_ms, 85_404);
    assert_eq!(synced.cover.as_deref(), Some(&[1u8, 2, 3, 4][..]));
    assert!(service.pending.is_empty(), "缓存命中不应发起网络请求");

    let fail_content = DouyinContent::Live {
        web_rid: "77068115374".to_string(),
    };
    let fail_key = fail_content.key();
    service
        .tx
        .send(FetchResult {
            key: fail_key.clone(),
            metadata: None,
            cover: None,
            cover_source_url: None,
            cover_attempted: false,
            cover_succeeded: false,
            finished_at: Instant::now(),
        })
        .unwrap();
    let synced = service.sync(&fail_content, &hints);
    assert!(synced.metadata.is_none());
    assert!(
        !service.pending.contains_key(&fail_key),
        "失败退避期内不应重复请求"
    );
    assert!(service.failed.contains_key(&fail_key));
}

#[test]
fn builds_page_hint_content_when_no_video_id_is_available() {
    let content = page_hint_content(
        "https://www.douyin.com/?recommend=1",
        "抖音-记录美好生活",
        Some("tibo 出来应战！"),
        Some("口罩哥研报60秒"),
        false,
        None,
    )
    .expect("推荐流页面应有提示型内容");
    assert!(matches!(content, DouyinContent::Page { live: false, .. }));
    let metadata = metadata_from_hints(
        &content,
        &DouyinHints {
            author: Some("口罩哥研报60秒".to_string()),
            title: Some("tibo 出来应战！".to_string()),
            duration_ms: Some(82_000),
            ..Default::default()
        },
    );
    assert_eq!(metadata.title, "tibo 出来应战！");
    assert_eq!(metadata.artist_line(), "@口罩哥研报60秒");
    assert!(!metadata.live);
    assert_eq!(metadata.duration_ms, 82_000);

    let live = page_hint_content(
        "https://www.douyin.com/?recommend=1",
        "抖音-记录美好生活",
        Some("进来助眠"),
        Some("傲慢之牢R"),
        true,
        None,
    )
    .expect("推荐流直播卡片应生成直播提示内容");
    assert!(matches!(live, DouyinContent::Page { live: true, .. }));
    let metadata = metadata_from_hints(
        &live,
        &DouyinHints {
            author: Some("傲慢之牢R".to_string()),
            title: Some("进来助眠".to_string()),
            live_status: Some("直播中".to_string()),
            ..Default::default()
        },
    );
    assert!(metadata.live);
    assert_eq!(metadata.title, "进来助眠");
    assert_eq!(metadata.artist_line(), "傲慢之牢R");
    assert_eq!(metadata.live_label(), "直播中");

    assert!(page_hint_content(
        "https://www.douyin.com/?recommend=1",
        "抖音-记录美好生活",
        None,
        None,
        false,
        None
    )
    .is_none());
    let live_doc = page_hint_content(
        "https://www.douyin.com/?recommend=1",
        "张珏的抖音直播间 - 抖音直播",
        None,
        None,
        false,
        None,
    )
    .expect("直播页文档标题应生成直播提示内容");
    assert!(matches!(live_doc, DouyinContent::Page { live: true, .. }));
    assert!(page_hint_content(
        "https://example.com/?recommend=1",
        "抖音-记录美好生活",
        Some("标题"),
        Some("作者"),
        true,
        None
    )
    .is_none());
}

#[test]
fn browser_page_info_classifies_feed_fallbacks() {
    let now = Instant::now();
    let video = browser::BrowserPageInfo {
        url: "https://www.douyin.com/?recommend=1".to_string(),
        document_title: "抖音-记录美好生活".to_string(),
        aweme_id: None,
        author: Some("口罩哥研报60秒".to_string()),
        title: Some("tibo 出来应战！".to_string()),
        position_ms: Some(33_000),
        duration_ms: Some(82_000),
        live_status: None,
        author_sec_uid: None,
        scanned_at: now,
    };
    assert!(matches!(
        video.content(),
        Some(DouyinContent::Page { live: false, .. })
    ));
    assert_eq!(video.hints().position_ms, Some(33_000));

    let live_card = browser::BrowserPageInfo {
        aweme_id: None,
        author: Some("傲慢之牢R".to_string()),
        title: Some("进来助眠".to_string()),
        live_status: Some("直播中".to_string()),
        ..video.clone()
    };
    assert!(matches!(
        live_card.content(),
        Some(DouyinContent::Page { live: true, .. })
    ));
    assert_eq!(live_card.hints().live_status.as_deref(), Some("直播中"));

    let with_id = browser::BrowserPageInfo {
        aweme_id: Some("7723114718298213673".to_string()),
        ..video
    };
    assert_eq!(
        with_id.content(),
        Some(DouyinContent::Video {
            aweme_id: "7723114718298213673".to_string()
        })
    );
}

#[test]
fn parses_author_sec_uid_and_profile_avatar_urls() {
    let href = "https://www.douyin.com/user/MS4wLjABAAAAKDI5l5Rjf3PKKdV5uT7gu1Z5En1d6z2WRUhgGuK3QnQ?enter_from=recommend&from_tab_name=main";
    assert_eq!(
        parse::parse_sec_uid_from_href(href).as_deref(),
        Some("MS4wLjABAAAAKDI5l5Rjf3PKKdV5uT7gu1Z5En1d6z2WRUhgGuK3QnQ")
    );
    assert!(parse::parse_sec_uid_from_href("https://www.douyin.com/user/self").is_none());
    assert!(
        parse::parse_sec_uid_from_href("https://example.com/user/MS4wLjABAAAA1234567890").is_none()
    );

    let profile = r#"{
        "user_info": {
            "avatar_thumb": {
                "url_list": ["https://p3.douyinpic.com/aweme/100x100/aweme-avatar/abc.jpeg?from=1"]
            },
            "avatar_medium": {
                "url_list": ["https://p3.douyinpic.com/aweme/100x100/aweme-avatar/abc.jpeg?from=1"]
            }
        }
    }"#;
    let urls = parse::parse_profile_avatar_response(profile);
    assert_eq!(urls.len(), 2);
    assert!(urls[0].contains("/720x720/"));
    assert!(urls[1].contains("/100x100/"));
    assert!(parse::parse_profile_avatar_response("not json").is_empty());
}

#[test]
fn media_service_reuses_cached_profile_cover_for_page_hints() {
    let mut service = DouyinMediaService::new();
    let content = DouyinContent::Page {
        key: "douyin:page:live-card".to_string(),
        live: true,
    };
    let sec_uid = "MS4wLjABAAAAKDI5l5Rjf3PKKdV5uT7gu1Z5En1d6z2WRUhgGuK3QnQ";
    let hints = DouyinHints {
        author: Some("张珏".to_string()),
        title: Some("欢迎来到下层区(横屏解锁全部画面)".to_string()),
        author_sec_uid: Some(sec_uid.to_string()),
        ..Default::default()
    };
    service
        .tx
        .send(FetchResult {
            key: content.key(),
            metadata: Some(DouyinMetadata {
                cover_url: Some("https://p26.douyinpic.com/aweme/720x720/avatar.jpeg".to_string()),
                ..Default::default()
            }),
            cover: Some(Arc::from(vec![9u8, 8, 7, 6])),
            cover_source_url: Some(format!("profile:{sec_uid}")),
            cover_attempted: true,
            cover_succeeded: true,
            finished_at: Instant::now(),
        })
        .unwrap();
    let synced = service.sync(&content, &hints);
    assert!(synced.metadata.is_none());
    assert_eq!(synced.cover.as_deref(), Some(&[9u8, 8, 7, 6][..]));
    assert!(service.pending.is_empty());
    let metadata = metadata_from_hints(&content, &hints);
    assert_eq!(metadata.title, "欢迎来到下层区(横屏解锁全部画面)");
    assert_eq!(metadata.artist_line(), "张珏");
    assert_eq!(metadata.live_label(), "直播中");
}
