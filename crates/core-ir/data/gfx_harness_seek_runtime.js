(function() {
  const CONFIG = window.__solarisHarnessConfig || {};
  const DURATION = typeof CONFIG.duration === "number" && Number.isFinite(CONFIG.duration) ? CONFIG.duration : 3;
  window.__solarisDuration = DURATION;
  const authoredEl = document.querySelector("[data-duration]");
  const authoredRaw = authoredEl ? parseFloat(authoredEl.getAttribute("data-duration") || "") : NaN;
  const AUTHORED_DURATION = Number.isFinite(authoredRaw) && authoredRaw > 0.05 ? authoredRaw : DURATION;
  const TIME_SCALE = DURATION > 0.05 ? AUTHORED_DURATION / DURATION : 1;
  const INITIAL_T = typeof CONFIG.initialTime === "number" && Number.isFinite(CONFIG.initialTime) ? CONFIG.initialTime : 0;
  let lastSeekTime = INITIAL_T;
  function seekAnimations(t) {
    let raw;
    if (CONFIG.fallbackToInitialOnNonFinite) {
      raw = typeof t === "number" && Number.isFinite(t) ? t : INITIAL_T;
    } else {
      const coerced = Number(t);
      raw = Number.isFinite(coerced) ? coerced : 0;
    }
    const clamped = Math.max(0, Math.min(DURATION, raw));
    lastSeekTime = clamped;
    const mappedT = Math.max(0, Math.min(AUTHORED_DURATION, clamped * TIME_SCALE));
    const ms = mappedT * 1000;
    if (typeof document.getAnimations === "function") {
      for (const anim of document.getAnimations()) {
        try {
          anim.pause();
          anim.currentTime = ms;
        } catch (_) {}
      }
    }
    if (window.gsap && window.gsap.globalTimeline && typeof window.gsap.globalTimeline.pause === "function") {
      try {
        window.gsap.globalTimeline.pause(mappedT, false);
      } catch (_) {}
    }
    const seenTls = new Set();
    const scrubTl = function(tl) {
      if (!tl || seenTls.has(tl) || typeof tl.pause !== "function" || typeof tl.seek !== "function") return;
      seenTls.add(tl);
      tl.pause();
      tl.seek(mappedT, false);
    };
    if (window.__timelines && typeof window.__timelines === "object") {
      for (const tl of Object.values(window.__timelines)) scrubTl(tl);
    }
    if (Array.isArray(window.__solarisAutoTimelines)) {
      for (const tl of window.__solarisAutoTimelines) scrubTl(tl);
    }
    if (typeof window.__solarisOnSeek === "function") {
      window.__solarisOnSeek(mappedT, AUTHORED_DURATION);
    }
  }
  window.__solarisSeek = seekAnimations;
  if (CONFIG.enablePostMessageBridge) {
    window.addEventListener("message", function(ev) {
      if (!ev || ev.source !== window.parent) return;
      if (ev.data && ev.data.type === "solaris:seek") {
        seekAnimations(ev.data.time);
      }
    });
  }
  const getReloadSeekTime = function() {
    return CONFIG.preserveLastSeekOnReload ? lastSeekTime : INITIAL_T;
  };
  seekAnimations(INITIAL_T);
  document.addEventListener("DOMContentLoaded", function() {
    seekAnimations(getReloadSeekTime());
  });
  window.addEventListener("load", function() {
    seekAnimations(getReloadSeekTime());
  });
  if (CONFIG.enablePostMessageBridge && window.parent && window.parent !== window) {
    window.parent.postMessage({ type: "solaris:gfx-ready" }, "*");
  }
})();
