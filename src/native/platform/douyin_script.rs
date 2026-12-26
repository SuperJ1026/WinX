//! 注入到快捷抖音 WebView2 窗口的页面桥接脚本。
//!
//! 脚本在页面脚本之前注入，周期性（800ms）收集当前页面的：
//! - URL / 文档标题；
//! - 当前可见 `<video>` 的播放状态/进度/时长与封面提示；
//! - 推荐流当前视频的 `aweme_id`（从 URL 或可见话题链接提取）与作者/描述兜底；
//! - 直播间的标题/主播/在线人数等 DOM 提示（主数据仍由后台抓取直播页 SSR 补全）。
//!
//! 通过 `window.chrome.webview.postMessage` 把状态对象发回宿主窗口线程，并暴露
//! `window.__winxDouyinBridge.command()` 供灵动岛播放/暂停/拖动进度调用。

pub(super) const BRIDGE_SCRIPT: &str = r##"(function () {
  if (window.top !== window) return;
  if (window.__winxDouyinBridge) return;

  var CONTROL_WORDS = {
    "倍速": 1, "智能": 1, "清屏": 1, "连播": 1, "发送": 1,
    "听抖音": 1, "直播中": 1, "展开": 1, "收起": 1, "加载中": 1,
    "作者声明": 1
  };
  var lastFallback = { at: 0, url: "", result: { author: "", desc: "" } };

  function viewportSize() {
    var doc = document.documentElement;
    return {
      w: window.innerWidth || (doc && doc.clientWidth) || 0,
      h: window.innerHeight || (doc && doc.clientHeight) || 0
    };
  }

  function isDouyinHost() {
    var host = String(location.hostname || "").toLowerCase();
    return host === "douyin.com" || host.slice(-11) === ".douyin.com";
  }

  function visibleRect(el) {
    if (!el) return null;
    var rect;
    try { rect = el.getBoundingClientRect(); } catch (e) { return null; }
    if (!rect || rect.width < 2 || rect.height < 2) return null;
    var vp = viewportSize();
    if (vp.w <= 0 || vp.h <= 0) return null;
    if (rect.right <= 0 || rect.bottom <= 0 || rect.left >= vp.w || rect.top >= vp.h) return null;
    return rect;
  }

  function overlapArea(rect) {
    var vp = viewportSize();
    var w = Math.max(0, Math.min(rect.right, vp.w) - Math.max(rect.left, 0));
    var h = Math.max(0, Math.min(rect.bottom, vp.h) - Math.max(rect.top, 0));
    return w * h;
  }

  function elementVisible(el) {
    var rect = visibleRect(el);
    if (!rect) return null;
    try {
      var style = window.getComputedStyle(el);
      if (style && (style.display === "none" || style.visibility === "hidden" ||
          style.visibility === "collapse" || Number(style.opacity) === 0)) {
        return null;
      }
    } catch (e) {}
    return rect;
  }

  function pickVideo() {
    var videos = document.querySelectorAll("video");
    var best = null;
    var bestScore = -1;
    for (var i = 0; i < videos.length; i++) {
      var video = videos[i];
      var rect = visibleRect(video);
      if (!rect) continue;
      var score = overlapArea(rect);
      if (!video.paused && !video.ended) score += 1e12;
      if (video.readyState >= 2) score += 1e9;
      if (score > bestScore) {
        bestScore = score;
        best = video;
      }
    }
    return best;
  }

  function isLiveUrl() {
    try {
      var url = new URL(location.href);
      var host = url.hostname.toLowerCase();
      if (host === "live.douyin.com") return true;
      if (/\/live\/[^\/]+/i.test(url.pathname)) return true;
      return url.searchParams.has("web_rid");
    } catch (e) {
      return false;
    }
  }

  function parseAwemeId(raw) {
    if (!raw) return "";
    try {
      var url = new URL(raw, location.href);
      var keys = ["modal_id", "aweme_id", "gid"];
      for (var i = 0; i < keys.length; i++) {
        var value = url.searchParams.get(keys[i]);
        if (value && /^\d{8,}$/.test(value)) return value;
      }
      var match = url.pathname.match(/\/(?:video|note|slides)\/(\d{8,})/);
      if (match) return match[1];
    } catch (e) {}
    return "";
  }

  function findAwemeId(video) {
    var direct = parseAwemeId(location.href);
    if (direct) return direct;
    var videoRect = video ? video.getBoundingClientRect() : null;
    var links = document.querySelectorAll(
      'a[href*="aweme_id="], a[href*="modal_id="], a[href*="/video/"], a[href*="/note/"]'
    );
    var bestId = "";
    var bestScore = -1;
    for (var i = 0; i < links.length; i++) {
      var link = links[i];
      var raw = link.getAttribute("href") || "";
      var id = parseAwemeId(raw);
      if (!id) continue;
      var rect = visibleRect(link);
      if (!rect) continue;
      var score = overlapArea(rect);
      if (videoRect) {
        var w = Math.max(0, Math.min(rect.right, videoRect.right) - Math.max(rect.left, videoRect.left));
        var h = Math.max(0, Math.min(rect.bottom, videoRect.bottom) - Math.max(rect.top, videoRect.top));
        if (w > 0 && h > 0) score += 1e12;
      }
      if (score > bestScore) {
        bestScore = score;
        bestId = id;
      }
    }
    return bestId;
  }

  function findAuthorSecUid(author) {
    if (!author) return "";
    var links = document.querySelectorAll('a[href*="/user/"]');
    for (var i = 0; i < links.length; i++) {
      var link = links[i];
      var text = String(link.textContent || "").replace(/\s+/g, " ").trim();
      if (text === "@" + author || text.indexOf("@" + author) === 0) {
        var href = String(link.getAttribute("href") || "");
        var match = href.match(/\/user\/([A-Za-z0-9_-]{16,})/);
        if (match) return match[1];
      }
    }
    return "";
  }

  function coverHint(video) {
    var cover = "";
    if (video && video.poster) cover = String(video.poster);
    if (!cover) {
      var meta = document.querySelector('meta[property="og:image"], meta[name="og:image"]');
      if (meta) cover = String(meta.getAttribute("content") || "");
    }
    if (!cover && video) {
      var videoRect = video.getBoundingClientRect();
      var parent = video.parentElement;
      for (var depth = 0; depth < 3 && parent && !cover; depth++) {
        var images = parent.querySelectorAll("img");
        var bestArea = 0;
        for (var i = 0; i < images.length; i++) {
          var img = images[i];
          var src = img.currentSrc || img.src || "";
          if (!/^https?:\/\//i.test(src)) continue;
          var rect = visibleRect(img);
          if (!rect || rect.width < 150 || rect.height < 150) continue;
          var w = Math.max(0, Math.min(rect.right, videoRect.right) - Math.max(rect.left, videoRect.left));
          var h = Math.max(0, Math.min(rect.bottom, videoRect.bottom) - Math.max(rect.top, videoRect.top));
          if (w <= 0 || h <= 0) continue;
          var area = w * h;
          if (area > bestArea) {
            bestArea = area;
            cover = src;
          }
        }
        parent = parent.parentElement;
      }
    }
    if (!cover && video) {
      var node = video;
      for (var bgDepth = 0; bgDepth < 3 && node && !cover; bgDepth++) {
        try {
          var bg = window.getComputedStyle(node).backgroundImage || "";
          var bgMatch = bg.match(/url\(["']?(https?:[^"')]+)["']?\)/i);
          if (bgMatch && /^https?:\/\//i.test(bgMatch[1])) cover = bgMatch[1];
        } catch (e) {}
        node = node.parentElement;
      }
    }
    return /^https?:\/\//i.test(cover) ? cover : "";
  }

  function fallbackVideoHints() {
    var now = Date.now();
    if (lastFallback.url === location.href && now - lastFallback.at < 2500) {
      return lastFallback.result;
    }
    var result = { author: "", desc: "", live: false };
    var pairs = [
      ['[data-e2e="video-author-name"]', "author"],
      ['[data-e2e="feed-video-author-name"]', "author"],
      ['[data-e2e="video-desc"]', "desc"],
      ['[data-e2e="feed-video-desc"]', "desc"]
    ];
    for (var p = 0; p < pairs.length; p++) {
      var el = document.querySelector(pairs[p][0]);
      if (!el) continue;
      var text = String(el.textContent || "").replace(/\s+/g, " ").trim();
      if (!text) continue;
      if (pairs[p][1] === "author") {
        if (!result.author) result.author = text.replace(/^@/, "");
      } else if (!result.desc) {
        result.desc = text;
      }
    }
    if (!result.author || !result.desc) {
      var vp = viewportSize();
      if (vp.w > 0 && vp.h > 0 && document.body) {
        var walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT);
        var node = walker.nextNode();
        var visited = 0;
        var authorFound = !!result.author;
        var descAfterAuthor = "";
        while (node && visited < 2500) {
          visited++;
          var el = node;
          var direct = "";
          for (var c = 0; c < el.childNodes.length; c++) {
            var child = el.childNodes[c];
            if (child.nodeType === 3) direct += child.nodeValue || "";
          }
          direct = direct.replace(/\s+/g, " ").trim();
          if (direct && direct.length <= 200) {
            var rect = visibleRect(el);
            if (rect && rect.left >= vp.w * 0.09 && rect.left < vp.w * 0.65 &&
                rect.right <= vp.w * 0.92 && rect.top > vp.h * 0.5 &&
                !el.closest("nav, aside, header, footer")) {
              if (direct === "直播中") {
                result.live = true;
              } else if (/^@[^\s@]{1,30}/.test(direct)) {
                if (!result.author) result.author = direct.slice(1).split(/\s+/)[0];
                authorFound = true;
              } else if (authorFound && !result.desc && !descAfterAuthor &&
                  direct.length >= 2 && !/^[@·]/.test(direct) &&
                  !/^\d{1,2}:\d{2}/.test(direct) && !/^[\d.,万亿]+$/.test(direct) &&
                  !CONTROL_WORDS[direct]) {
                descAfterAuthor = direct;
              }
              if (result.author && (result.desc || descAfterAuthor)) break;
            }
          }
          node = walker.nextNode();
        }
        if (!result.desc && descAfterAuthor) result.desc = descAfterAuthor;
      }
    }
    lastFallback = { at: now, url: location.href, result: result };
    return result;
  }

  function liveHints(video) {
    var result = { author: "", desc: "", cover: coverHint(video), liveViewers: "" };
    var title = String(document.title || "");
    var head = title.split(" - ")[0].trim();
    if (head.slice(-6) === "的抖音直播间") {
      result.author = head.slice(0, -6).trim();
    } else if (head.slice(-4) === "的直播间") {
      result.author = head.slice(0, -4).trim();
    }
    var titleSelectors = ['[data-e2e="live-room-title"]', '[data-e2e="anchor-title"]'];
    for (var i = 0; i < titleSelectors.length; i++) {
      var el = document.querySelector(titleSelectors[i]);
      if (!el) continue;
      var text = String(el.textContent || "").replace(/\s+/g, " ").trim();
      if (text) {
        result.desc = text;
        break;
      }
    }
    var viewerSelectors = [
      '[data-e2e="watch-count"]', '[data-e2e="online-count"]',
      '[data-e2e="room-user-count"]', '[data-e2e="audience-count"]'
    ];
    for (var v = 0; v < viewerSelectors.length; v++) {
      var viewerEl = document.querySelector(viewerSelectors[v]);
      if (!viewerEl) continue;
      var viewerText = String(viewerEl.textContent || "").replace(/\s+/g, " ").trim();
      var match = viewerText.match(/(\d+(?:\.\d+)?\s*万?)/);
      if (match) {
        result.liveViewers = match[1].replace(/\s+/g, "");
        break;
      }
    }
    return result;
  }

  function collectState() {
    if (!isDouyinHost()) {
      return {
        source: "winx-douyin", url: location.href, title: document.title || "",
        awemeId: "", author: "", desc: "", cover: "", playing: false,
        positionMs: 0, durationMs: 0, live: false, liveViewers: ""
      };
    }
    var video = pickVideo();
    var live = isLiveUrl();
    var awemeId = live ? "" : findAwemeId(video);
    var playing = false;
    var positionMs = 0;
    var durationMs = 0;
    if (video) {
      playing = !video.paused && !video.ended && video.readyState > 0;
      if (isFinite(video.currentTime) && video.currentTime > 0) {
        positionMs = Math.round(video.currentTime * 1000);
      }
      if (isFinite(video.duration) && video.duration > 0) {
        durationMs = Math.round(video.duration * 1000);
      }
    }
    var hints;
    var isLiveContent = live;
    if (live) {
      hints = liveHints(video);
    } else {
      var fallback = fallbackVideoHints();
      isLiveContent = live || !!fallback.live;
      hints = {
        author: fallback.author, desc: fallback.desc,
        cover: coverHint(video), liveViewers: ""
      };
    }
    var authorSecUid = hints.authorSecUid || findAuthorSecUid(hints.author);
    return {
      source: "winx-douyin",
      url: location.href,
      title: document.title || "",
      awemeId: awemeId || "",
      author: hints.author || "",
      desc: hints.desc || "",
      cover: hints.cover || "",
      playing: playing,
      positionMs: positionMs,
      durationMs: durationMs,
      live: isLiveContent,
      liveViewers: hints.liveViewers || "",
      authorSecUid: authorSecUid || ""
    };
  }

  var lastPayload = "";

  function report() {
    try {
      var state = collectState();
      var payload = JSON.stringify(state);
      if (payload === lastPayload) return;
      lastPayload = payload;
      if (window.chrome && window.chrome.webview && window.chrome.webview.postMessage) {
        window.chrome.webview.postMessage(state);
      }
    } catch (e) {}
  }

  window.__winxDouyinBridge = {
    pickVideo: pickVideo,
    report: report,
    command: function (action, positionMs) {
      var video = pickVideo();
      if (!video) return;
      try {
        if (action === "toggle") {
          if (video.paused) {
            var playPromise = video.play();
            if (playPromise && playPromise.catch) playPromise.catch(function () {});
          } else {
            video.pause();
          }
        } else if (action === "play") {
          var promise = video.play();
          if (promise && promise.catch) promise.catch(function () {});
        } else if (action === "pause") {
          video.pause();
        } else if (action === "seek" && isFinite(positionMs)) {
          video.currentTime = Math.max(0, Number(positionMs) / 1000);
        }
      } catch (e) {}
      window.setTimeout(report, 120);
    }
  };

  window.setInterval(report, 800);
  document.addEventListener("play", report, true);
  document.addEventListener("pause", report, true);
  document.addEventListener("loadedmetadata", report, true);
  document.addEventListener("ended", report, true);
  window.addEventListener("popstate", report);
  window.addEventListener("hashchange", report);
  window.setTimeout(report, 250);
})();"##;

#[cfg(test)]
mod tests {
    use super::BRIDGE_SCRIPT;

    #[test]
    fn bridge_script_exposes_expected_contract() {
        assert!(BRIDGE_SCRIPT.contains("window.__winxDouyinBridge"));
        assert!(BRIDGE_SCRIPT.contains("winx-douyin"));
        assert!(BRIDGE_SCRIPT.contains("postMessage"));
        assert!(BRIDGE_SCRIPT.contains("aweme_id="));
        assert!(BRIDGE_SCRIPT.contains("command: function"));
    }
}
