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

// Hero Demo Video: theme-aware sources + WCAG Pause/Play + reduced motion
const demoVideo = document.getElementById("demo-video");
const demoToggle = document.getElementById("demo-toggle");

if (demoVideo && demoToggle) {
  const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
  const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
  let currentTheme = "";

  function updateToggleLabel(isPlaying) {
    demoToggle.textContent = isPlaying ? "Pause demo" : "Play demo";
  }

  function applyVideoTheme() {
    const theme = darkQuery.matches ? "dark" : "light";
    if (theme === currentTheme) return;
    currentTheme = theme;

    const wasPaused = demoVideo.paused;
    const posterName = theme === "dark" ? "deskphone-dark.png" : "deskphone-light.png";
    demoVideo.setAttribute("poster", `screenshots/${posterName}`);

    const webm = demoVideo.querySelector('source[type="video/webm"]');
    const mp4 = demoVideo.querySelector('source[type="video/mp4"]');
    if (webm) webm.src = `screenshots/deskphone-demo-${theme}.webm?v=3`;
    if (mp4) mp4.src = `screenshots/deskphone-demo-${theme}.mp4?v=3`;

    demoVideo.load();
    if (!wasPaused && !motionQuery.matches) {
      demoVideo.play().catch(() => {});
    }
  }

  if (motionQuery.matches) {
    demoVideo.pause();
    demoVideo.removeAttribute("autoplay");
    updateToggleLabel(false);
  } else {
    updateToggleLabel(!demoVideo.paused);
  }

  applyVideoTheme();
  darkQuery.addEventListener("change", applyVideoTheme);

  demoToggle.addEventListener("click", () => {
    if (demoVideo.paused) {
      demoVideo.play().then(
        () => updateToggleLabel(true),
        () => updateToggleLabel(false)
      );
    } else {
      demoVideo.pause();
      updateToggleLabel(false);
    }
  });

  demoVideo.addEventListener("play", () => updateToggleLabel(true));
  demoVideo.addEventListener("pause", () => updateToggleLabel(false));
}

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

    targetTab.scrollIntoView({ block: "nearest", inline: "nearest" });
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
