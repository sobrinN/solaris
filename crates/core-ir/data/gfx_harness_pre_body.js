(function() {
  window.__solarisAutoTimelines = [];
  window.__solarisScriptErrors = [];
  window.addEventListener("error", function(ev) {
    if (ev && ev.message) window.__solarisScriptErrors.push(String(ev.message));
  });
  if (window.gsap && typeof window.gsap.timeline === "function") {
    const origTl = window.gsap.timeline.bind(window.gsap);
    window.gsap.timeline = function() {
      const tl = origTl.apply(this, arguments);
      window.__solarisAutoTimelines.push(tl);
      return tl;
    };
  }
})();
