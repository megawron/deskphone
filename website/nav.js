// Conditionally load the Popover API polyfill only when native support is missing
if (!Object.hasOwn(HTMLElement.prototype, "popover")) {
  import("https://unpkg.com/@oddbird/popover-polyfill@latest/dist/popover.min.js");
}

const header = document.querySelector(".site-header");
const inner = document.querySelector(".header-inner");
const menu = document.getElementById("site-menu");

if (header && inner && menu) {
  let isWide = false;
  let lastHeaderWidth = 0;

  const isMenuOpen = () => {
    try {
      if (menu.matches(":popover-open")) return true;
    } catch {
      // Fallback for browsers without native :popover-open selector
    }
    return menu.classList.contains(":popover-open");
  };

  function syncNavLayout() {
    const currentWidth = header.getBoundingClientRect().width;

    // While collapsed, only remeasure when the header has grown to avoid layout thrashing
    if (!isWide && currentWidth <= lastHeaderWidth && lastHeaderWidth > 0) {
      lastHeaderWidth = currentWidth;
      return;
    }
    lastHeaderWidth = currentWidth;

    const wasOpen = !isWide && isMenuOpen();

    // Temporarily disable transitions during measurement to prevent flicker
    header.classList.add("is-measuring");
    header.classList.add("is-wide");
    menu.removeAttribute("popover");

    const fitsInline = inner.scrollWidth <= inner.clientWidth;

    if (fitsInline) {
      isWide = true;
    } else {
      isWide = false;
      header.classList.remove("is-wide");
      menu.setAttribute("popover", "auto");
      if (wasOpen && typeof menu.showPopover === "function") {
        try {
          menu.showPopover();
        } catch {
          // Ignore if polyfill has not finished initializing yet
        }
      }
    }

    requestAnimationFrame(() => {
      header.classList.remove("is-measuring");
    });
  }

  // Close the mobile popover menu when selecting an in-page anchor link
  menu.addEventListener("click", (event) => {
    const link = event.target.closest('a[href^="#"]');
    if (link && !isWide && isMenuOpen() && typeof menu.hidePopover === "function") {
      menu.hidePopover();
    }
  });

  const observer = new ResizeObserver(syncNavLayout);
  observer.observe(header);
  observer.observe(menu);

  if (document.fonts && document.fonts.ready) {
    document.fonts.ready.then(() => {
      lastHeaderWidth = 0;
      syncNavLayout();
    });
  }

  syncNavLayout();
}

if (header) {
  const syncHeaderScrolled = () => {
    header.classList.toggle("is-scrolled", window.scrollY > 8);
  };
  syncHeaderScrolled();
  window.addEventListener("scroll", syncHeaderScrolled, { passive: true });
}

// Theme-aware demo videos + WCAG Pause/Play + reduced motion
const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");

function setupThemeVideo({ video, toggle, prefix, version, playLabel, pauseLabel, posterPrefix }) {
  if (!video || !toggle) return null;

  let currentTheme = "";
  let userPaused = false;

  const updateLabel = (isPlaying) => {
    toggle.textContent = isPlaying ? pauseLabel : playLabel;
  };

  const applyTheme = () => {
    const theme = darkQuery.matches ? "dark" : "light";
    if (theme === currentTheme) return;
    currentTheme = theme;

    const wasPaused = video.paused;
    video.setAttribute("poster", `screenshots/${posterPrefix}-${theme}.png`);

    const webm = video.querySelector('source[type="video/webm"]');
    const mp4 = video.querySelector('source[type="video/mp4"]');
    if (webm) webm.src = `screenshots/${prefix}-${theme}.webm?v=${version}`;
    if (mp4) mp4.src = `screenshots/${prefix}-${theme}.mp4?v=${version}`;

    video.load();
    if (!wasPaused && !userPaused && !motionQuery.matches) {
      video.play().catch(() => {});
    }
  };

  if (motionQuery.matches) {
    video.pause();
    video.removeAttribute("autoplay");
    updateLabel(false);
  } else {
    updateLabel(!video.paused);
  }

  applyTheme();
  darkQuery.addEventListener("change", applyTheme);

  motionQuery.addEventListener("change", (event) => {
    if (event.matches) {
      video.pause();
      video.removeAttribute("autoplay");
      updateLabel(false);
    }
  });

  toggle.addEventListener("click", () => {
    if (video.paused) {
      userPaused = false;
      video.play().then(
        () => updateLabel(true),
        () => updateLabel(false)
      );
    } else {
      userPaused = true;
      video.pause();
      updateLabel(false);
    }
  });

  video.addEventListener("play", () => updateLabel(true));
  video.addEventListener("pause", () => updateLabel(false));

  return {
    setTabActive(active) {
      if (!active) {
        if (!video.paused) video.pause();
      } else if (!userPaused && !motionQuery.matches && video.paused) {
        video.play().catch(() => {});
      }
    },
  };
}

setupThemeVideo({
  video: document.getElementById("demo-video"),
  toggle: document.getElementById("demo-toggle"),
  prefix: "deskphone-demo",
  posterPrefix: "deskphone",
  version: 6,
  playLabel: "Play demo",
  pauseLabel: "Pause demo",
});

const adaptiveVideoCtrl = setupThemeVideo({
  video: document.getElementById("adaptive-video"),
  toggle: document.getElementById("adaptive-toggle"),
  prefix: "deskphone-adaptive",
  posterPrefix: "deskphone-wide",
  version: 1,
  playLabel: "Play loop",
  pauseLabel: "Pause loop",
});

// Accessible Screenshot Gallery Tabs (selection follows focus + Find-in-Page beforematch)
const tablist = document.querySelector('.gallery-tabs [role="tablist"]');
const tabs = tablist ? Array.from(tablist.querySelectorAll('[role="tab"]')) : [];
const panels = Array.from(document.querySelectorAll('.gallery-tabs [role="tabpanel"]'));

if (tabs.length && panels.length) {
  function selectTab(targetTab, moveFocus = false) {
    const idx = tabs.indexOf(targetTab);
    if (idx === -1) return;

    tabs.forEach((tab, i) => {
      const selected = i === idx;
      tab.setAttribute("aria-selected", selected ? "true" : "false");
      tab.tabIndex = selected ? 0 : -1;
      tab.toggleAttribute("focusgroupstart", selected);
    });

    panels.forEach((panel, i) => {
      if (i === idx) {
        panel.hidden = false;
        panel.tabIndex = 0;
      } else {
        panel.hidden = "until-found";
        panel.removeAttribute("tabindex");
      }
    });

    if (adaptiveVideoCtrl) {
      adaptiveVideoCtrl.setTabActive(targetTab.id === "tab-adaptive");
    }

    if (tablist.scrollWidth > tablist.clientWidth + 1) {
      targetTab.scrollIntoView({ block: "nearest", inline: "nearest", container: "nearest" });
    }
    if (moveFocus) {
      targetTab.focus();
    }
  }

  tabs.forEach((tab, idx) => {
    tab.addEventListener("click", () => selectTab(tab));

    tab.addEventListener("keydown", (event) => {
      let nextIdx = null;
      if (event.key === "ArrowRight") nextIdx = (idx + 1) % tabs.length;
      else if (event.key === "ArrowLeft") nextIdx = (idx - 1 + tabs.length) % tabs.length;
      else if (event.key === "Home") nextIdx = 0;
      else if (event.key === "End") nextIdx = tabs.length - 1;

      if (nextIdx !== null) {
        event.preventDefault();
        selectTab(tabs[nextIdx], true);
      }
    });
  });

  panels.forEach((panel, idx) => {
    panel.addEventListener("beforematch", () => {
      selectTab(tabs[idx], false);
    });
  });
}

// Mobile Screenshot Carousel Indicator Dots
const mobileTrioTrack = document.querySelector(".mobile-trio-grid");
const mobileTrioDots = Array.from(document.querySelectorAll(".mobile-trio-dots button"));

if (mobileTrioTrack && mobileTrioDots.length) {
  const slides = Array.from(mobileTrioTrack.querySelectorAll("picture"));
  let scrollRaf = null;

  function setActiveDot(activeIdx) {
    mobileTrioDots.forEach((dot, i) => {
      dot.setAttribute("aria-current", i === activeIdx ? "true" : "false");
    });
  }

  function syncActiveDot() {
    scrollRaf = null;
    if (!slides.length) return;
    const center = mobileTrioTrack.scrollLeft + mobileTrioTrack.clientWidth / 2;
    let bestIdx = 0;
    let bestDist = Infinity;

    slides.forEach((slide, i) => {
      const slideCenter = slide.offsetLeft + slide.offsetWidth / 2;
      const dist = Math.abs(slideCenter - center);
      if (dist < bestDist) {
        bestDist = dist;
        bestIdx = i;
      }
    });

    setActiveDot(bestIdx);
  }

  mobileTrioTrack.addEventListener(
    "scroll",
    () => {
      if (scrollRaf === null) {
        scrollRaf = requestAnimationFrame(syncActiveDot);
      }
    },
    { passive: true }
  );

  mobileTrioDots.forEach((dot, idx) => {
    dot.addEventListener("click", () => {
      const slide = slides[idx];
      if (!slide) return;
      const targetLeft = slide.offsetLeft - (mobileTrioTrack.clientWidth - slide.offsetWidth) / 2;
      const maxLeft = mobileTrioTrack.scrollWidth - mobileTrioTrack.clientWidth;
      const clamped = Math.max(0, Math.min(targetLeft, maxLeft));
      const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

      mobileTrioTrack.scrollTo({
        left: clamped,
        behavior: reducedMotion ? "auto" : "smooth",
      });
      setActiveDot(idx);
    });
  });
}
