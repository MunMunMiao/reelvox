/* ============================================================================
 * Reelvox Design System — Shared Interactive Shell & Exact Production SVG Assets
 * Zero external dependencies. Works directly via file:// in any modern browser.
 * ============================================================================ */

(function () {
  "use strict";

  const THEME_KEY = "reelvox-design-theme";
  const DIR_KEY = "reelvox-design-dir";

  /* ── 1. Exact Production SVGs from `resources/icons/` & `crates/rv-ui-kit/assets/` ── */
  const BRAND = {
    appIcon: `<svg viewBox="0 0 64 64" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
      <defs>
        <mask id="nab-reel-mask-shared">
          <rect width="64" height="64" fill="white"/>
          <path d="M24.4 18.84 A15.2 15.2 0 0 1 39.6 18.84 L36.5 24.21 A9 9 0 0 0 27.5 24.21 Z" fill="black" stroke="black" stroke-width="3.2" stroke-linejoin="round"/>
          <path d="M24.4 18.84 A15.2 15.2 0 0 1 39.6 18.84 L36.5 24.21 A9 9 0 0 0 27.5 24.21 Z" fill="black" stroke="black" stroke-width="3.2" stroke-linejoin="round" transform="rotate(120 32 32)"/>
          <path d="M24.4 18.84 A15.2 15.2 0 0 1 39.6 18.84 L36.5 24.21 A9 9 0 0 0 27.5 24.21 Z" fill="black" stroke="black" stroke-width="3.2" stroke-linejoin="round" transform="rotate(240 32 32)"/>
          <circle cx="32" cy="32" r="5.6" fill="black"/>
        </mask>
        <mask id="nab-hub-mask-shared">
          <rect width="64" height="64" fill="white"/>
          <circle cx="32" cy="32" r="2.1" fill="black"/>
        </mask>
      </defs>
      <rect x="0.75" y="0.75" width="62.5" height="62.5" rx="14.5" fill="#1C1C20" stroke="#303038" stroke-width="1.5"/>
      <circle cx="32" cy="32" r="20.6" fill="#F5F5F7" mask="url(#nab-reel-mask-shared)"/>
      <circle cx="32" cy="32" r="5.4" fill="#F07D4F" mask="url(#nab-hub-mask-shared)"/>
    </svg>`,

    reel: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" aria-hidden="true">
      <path fill="currentColor" fill-rule="evenodd" d="M11.4 32 A20.6 20.6 0 1 0 52.6 32 A20.6 20.6 0 1 0 11.4 32 Z
        M23.60000000 17.45435935 A16.8 16.8 0 0 1 40.40000000 17.45435935 A1.6 1.6 0 0 1 40.98568209 19.63992821 L37.88568209 25.00992821 A1.6 1.6 0 0 1 35.70000000 25.59564065 A7.4 7.4 0 0 0 28.30000000 25.59564065 A1.6 1.6 0 0 1 26.11431791 25.00992821 L23.01431791 19.63992821 A1.6 1.6 0 0 1 23.60000000 17.45435935 Z
        M48.79689431 31.99820693 A16.8 16.8 0 0 1 40.39689431 46.54743371 A1.6 1.6 0 0 1 38.21129512 45.96186486 L35.11073870 40.59218611 A1.6 1.6 0 0 1 35.69633790 38.40647367 A7.4 7.4 0 0 0 39.39633790 31.99788568 A1.6 1.6 0 0 1 40.99642079 30.39788569 L47.19697721 30.39820693 A1.6 1.6 0 0 1 48.79689431 31.99820693 Z
        M23.60310569 46.54743371 A16.8 16.8 0 0 1 15.20310569 31.99820693 A1.6 1.6 0 0 1 16.80302279 30.39820693 L23.00357921 30.39788569 A1.6 1.6 0 0 1 24.60366210 31.99788568 A7.4 7.4 0 0 0 28.30366210 38.40647367 A1.6 1.6 0 0 1 28.88926130 40.59218611 L25.78870488 45.96186486 A1.6 1.6 0 0 1 23.60310569 46.54743371 Z
        M26.4 32 A5.6 5.6 0 1 0 37.6 32 A5.6 5.6 0 1 0 26.4 32 Z"/>
    </svg>`,

    hub: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" aria-hidden="true">
      <circle cx="32" cy="32" r="3.75" fill="none" stroke="currentColor" stroke-width="3.3"/>
    </svg>`
  };

  /* Exact 19 Studio SVG overrides from `crates/rv-ui-kit/assets/icons/` + auxiliary Lucide chrome */
  const ICONS = {
    /* 5 Filled Transport Controls */
    "play":          { kind: "filled", svg: `<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z"/></svg>` },
    "pause":         { kind: "filled", svg: `<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="14" y="3" width="5" height="18" rx="1"/><rect x="5" y="3" width="5" height="18" rx="1"/></svg>` },
    "square":        { kind: "filled", svg: `<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect width="18" height="18" x="3" y="3" rx="2"/></svg>` },
    "skip-back":     { kind: "filled", svg: `<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M17.971 4.285A2 2 0 0 1 21 6v12a2 2 0 0 1-3.029 1.715l-9.997-5.998a2 2 0 0 1-.003-3.432z"/><rect x="2" y="3" width="3" height="18" rx="1.5"/></svg>` },
    "skip-forward":  { kind: "filled", svg: `<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="19" y="3" width="3" height="18" rx="1.5"/><path d="M6.029 4.285A2 2 0 0 0 3 6v12a2 2 0 0 0 3.029 1.715l9.997-5.998a2 2 0 0 0 .003-3.432z"/></svg>` },

    /* 14 Studio 1.65px Stroke Chrome Icons */
    "search":        { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m21 21-4.34-4.34"/><circle cx="11" cy="11" r="8"/></svg>` },
    "settings":      { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/></svg>` },
    "panel-left":    { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/></svg>` },
    "panel-bottom":  { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 15h18"/></svg>` },
    "panel-right":   { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M15 3v18"/></svg>` },
    "plus":          { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12h14"/><path d="M12 5v14"/></svg>` },
    "x":             { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>` },
    "arrow-up":      { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m5 12 7-7 7 7"/><path d="M12 19V5"/></svg>` },
    "arrow-up-right":{ kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 7h10v10"/><path d="M7 17 17 7"/></svg>` },
    "chevron-down":  { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>` },
    "chevron-left":  { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6"/></svg>` },
    "chevron-right": { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m9 18 6-6-6-6"/></svg>` },
    "volume-2":      { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/></svg>` },
    "volume-x":      { kind: "studio", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 4.702a.7.7 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.7.7 0 0 0 11 19.298z"/><path d="m16.5 14.5 5-5"/><path d="m16.5 9.5 5 5"/></svg>` },

    /* Auxiliary UI icons (Lucide-aligned 1.65px) used inside Settings & Plugin showcases */
    "repeat":        { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m17 2 4 4-4 4"/><path d="M3 11v-1a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/></svg>` },
    "shuffle":       { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m18 14 4 4-4 4"/><path d="m18 2 4 4-4 4"/><path d="M2 18h1.973a4 4 0 0 0 3.3-1.7l5.454-8.6a4 4 0 0 1 3.3-1.7H22"/><path d="M2 6h1.972a4 4 0 0 1 3.6 2.2"/><path d="M22 18h-6.041a4 4 0 0 1-3.3-1.8l-.359-.45"/></svg>` },
    "info":          { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></svg>` },
    "check":         { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>` },
    "alert-triangle":{ kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/></svg>` },
    "alert-circle":  { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="10"/><path d="M12 8v4"/><path d="M12 16h.01"/></svg>` },
    "server":        { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect width="20" height="8" x="2" y="2" rx="2"/><rect width="20" height="8" x="2" y="14" rx="2"/><line x1="6" x2="6.01" y1="6" y2="6"/><line x1="6" x2="6.01" y1="18" y2="18"/></svg>` },
    "zap":           { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z"/></svg>` },
    "plug":          { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z"/></svg>` },
    "music":         { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>` },
    "file-text":     { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/></svg>` },
    "folder":        { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/></svg>` },
    "trash":         { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>` },
    "copy":          { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect width="14" height="14" x="8" y="8" rx="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>` },
    "sparkles":      { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/></svg>` },
    "clock":         { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/></svg>` },
    "eye":           { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0"/><circle cx="12" cy="12" r="3"/></svg>` },
    "download":      { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/></svg>` },
    "maximize":      { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/></svg>` },
    "rotate-cw":     { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/></svg>` },
    "sliders":       { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/></svg>` },
    "activity":      { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/></svg>` },
    "bar-chart":     { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="18" x2="18" y1="20" y2="10"/><line x1="12" x2="12" y1="20" y2="4"/><line x1="6" x2="6" y1="20" y2="14"/></svg>` },
    "disc":          { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="2"/></svg>` },
    "funnel":        { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polygon points="22 3 2 3 10 12.46 10 19 14 21 14 12.46 22 3"/></svg>` },
    "sun":           { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/></svg>` },
    "moon":          { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/></svg>` },
    "monitor":       { kind: "aux", svg: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect width="20" height="14" x="2" y="3" rx="2"/><line x1="8" x2="16" y1="21" y2="21"/><line x1="12" x2="12" y1="17" y2="21"/></svg>` }
  };

  let maskUid = 0;
  function renderAppIcon() {
    const id = ++maskUid;
    return BRAND.appIcon
      .replaceAll("nab-reel-mask-shared", `nab-reel-mask-${id}`)
      .replaceAll("nab-hub-mask-shared", `nab-hub-mask-${id}`);
  }
  BRAND.renderAppIcon = renderAppIcon;
  window.RV_BRAND = BRAND;
  window.RV_ICONS = ICONS;

  /* ── 2. Theme (`<meta name="color-scheme">`) & RTL Manager ── */
  function getMetaScheme() {
    let meta = document.querySelector('meta[name="color-scheme"]');
    if (!meta) {
      meta = document.createElement("meta");
      meta.name = "color-scheme";
      meta.content = "light dark";
      document.head.appendChild(meta);
    }
    return meta;
  }

  function applyTheme(mode) {
    const valid = mode === "dark" || mode === "light" ? mode : "light dark";
    getMetaScheme().content = valid;
    try { localStorage.setItem(THEME_KEY, valid); } catch (_) {}
    document.querySelectorAll("[data-theme-opt]").forEach((btn) => {
      btn.setAttribute("aria-selected", String(btn.dataset.themeOpt === valid));
    });
    document.dispatchEvent(new CustomEvent("rv-theme-change", { detail: { mode: valid } }));
  }

  function applyDir(dir) {
    const valid = dir === "rtl" ? "rtl" : "ltr";
    document.documentElement.dir = valid;
    try { localStorage.setItem(DIR_KEY, valid); } catch (_) {}
    const btn = document.getElementById("doc-rtl-toggle");
    if (btn) btn.setAttribute("aria-pressed", String(valid === "rtl"));
  }

  function isDarkResolved() {
    const content = getMetaScheme().content;
    if (content === "dark") return true;
    if (content === "light") return false;
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
  }

  /* Restore immediately before paint */
  try {
    const savedTheme = localStorage.getItem(THEME_KEY);
    if (savedTheme) getMetaScheme().content = savedTheme;
    const savedDir = localStorage.getItem(DIR_KEY);
    if (savedDir === "rtl") document.documentElement.dir = "rtl";
  } catch (_) {}

  window.addEventListener("storage", (e) => {
    if (e.key === THEME_KEY && e.newValue) applyTheme(e.newValue);
    if (e.key === DIR_KEY && e.newValue) applyDir(e.newValue);
  });

  /* ── 3. Toast Helper ── */
  function showToast(text, tone) {
    let region = document.getElementById("doc-toast-region");
    if (!region) {
      region = document.createElement("div");
      region.id = "doc-toast-region";
      region.className = "doc-toast-region";
      region.setAttribute("aria-live", "polite");
      document.body.appendChild(region);
    }
    const el = document.createElement("div");
    el.className = "rv-toast";
    const iconName = tone === "err" ? "alert-circle" : tone === "warn" ? "alert-triangle" : "check";
    const colorVar = tone === "err" ? "var(--err)" : tone === "warn" ? "var(--warn)" : "var(--ok)";
    el.innerHTML = `<span style="width:14px;height:14px;color:${colorVar};display:inline-flex">${ICONS[iconName].svg}</span><span>${text}</span>`;
    region.appendChild(el);
    setTimeout(() => el.remove(), 2200);
  }
  window.rvToast = showToast;

  /* ── 4. WCAG 2.1 Luminance & Contrast Calculator ── */
  function parseColor(str) {
    str = str.trim();
    if (str.startsWith("#")) {
      const hex = str.slice(1);
      const r = parseInt(hex.slice(0, 2), 16);
      const g = parseInt(hex.slice(2, 4), 16);
      const b = parseInt(hex.slice(4, 6), 16);
      return [r, g, b, 1];
    }
    const m = str.match(/rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)/);
    if (m) return [+m[1], +m[2], +m[3], m[4] === undefined ? 1 : +m[4]];
    return [0, 0, 0, 1];
  }
  function composite(fg, bg) {
    const a = fg[3];
    return [
      fg[0] * a + bg[0] * (1 - a),
      fg[1] * a + bg[1] * (1 - a),
      fg[2] * a + bg[2] * (1 - a),
      1
    ];
  }
  function relLuma(rgb) {
    const ch = rgb.slice(0, 3).map((v) => {
      const c = v / 255;
      return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
    });
    return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
  }
  function contrastRatio(fgStr, bgStr, canvasStr) {
    const canvas = parseColor(canvasStr || "#ffffff");
    const bg = composite(parseColor(bgStr), canvas);
    const fg = composite(parseColor(fgStr), bg);
    const l1 = relLuma(fg);
    const l2 = relLuma(bg);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  }
  window.rvContrast = contrastRatio;
  window.rvIsDark = isDarkResolved;

  /* ── 5. Navigation Bar & Declarative Hydration ── */
  const NAV_ITEMS = [
    { href: "index.html",                  label: "总览 Hub" },
    { href: "01-brand-and-icons.html",     label: "01 品牌与图标" },
    { href: "02-tokens-and-theme.html",    label: "02 Tokens 与对比度" },
    { href: "03-components.html",          label: "03 组件库" },
    { href: "04-workbench-shell.html",     label: "04 主工作台" },
    { href: "05-settings-and-dialogs.html",label: "05 设置与弹窗" },
    { href: "06-plugins.html",             label: "06 内置插件 (9)" }
  ];

  function mountDocHeader() {
    const mount = document.getElementById("doc-header");
    if (!mount) return;
    const current = (location.pathname.split("/").pop() || "index.html");
    const currentTheme = getMetaScheme().content;
    const isRtl = document.documentElement.dir === "rtl";

    mount.innerHTML = `
      <header class="doc-topbar">
        <a class="doc-brand-link" href="index.html">
          <span class="rv-brand-tile" style="width:24px;height:24px;border-radius:6px">${renderAppIcon()}</span>
          <span>Reelvox</span>
          <span class="doc-brand-sub">Design System</span>
        </a>
        <nav class="doc-nav" aria-label="设计文档导航">
          ${NAV_ITEMS.map((item) =>
            `<a href="${item.href}"${current === item.href ? ' aria-current="page"' : ""}>${item.label}</a>`
          ).join("")}
        </nav>
        <div class="doc-controls">
          <div class="rv-segmented xs" role="tablist" aria-label="主题切换">
            <button role="tab" data-theme-opt="light dark" aria-selected="${currentTheme === "light dark"}" title="跟随系统">自动</button>
            <button role="tab" data-theme-opt="light" aria-selected="${currentTheme === "light"}" title="浅色模式">浅色</button>
            <button role="tab" data-theme-opt="dark" aria-selected="${currentTheme === "dark"}" title="深色模式">深色</button>
          </div>
          <button id="doc-rtl-toggle" class="rv-chip" type="button" aria-pressed="${isRtl}" title="切换阿拉伯语 RTL 镜像布局">RTL</button>
        </div>
      </header>
    `;

    mount.querySelectorAll("[data-theme-opt]").forEach((btn) => {
      btn.addEventListener("click", () => applyTheme(btn.dataset.themeOpt));
    });
    const rtlBtn = document.getElementById("doc-rtl-toggle");
    if (rtlBtn) {
      rtlBtn.addEventListener("click", () => {
        applyDir(document.documentElement.dir === "rtl" ? "ltr" : "rtl");
      });
    }
  }

  function hydrateIcons(root) {
    (root || document).querySelectorAll("[data-rv-icon]").forEach((el) => {
      const name = el.dataset.rvIcon;
      const entry = ICONS[name];
      if (!entry) return;
      const size = el.dataset.size || "14";
      el.innerHTML = entry.svg;
      const svg = el.firstElementChild;
      if (svg) {
        svg.setAttribute("width", size);
        svg.setAttribute("height", size);
      }
    });
    (root || document).querySelectorAll("[data-rv-brand]").forEach((el) => {
      const kind = el.dataset.rvBrand;
      if (kind === "app-icon") {
        el.innerHTML = renderAppIcon();
      } else if (kind === "mark") {
        const spin = el.dataset.spin === "true" ? " rv-brand-spin" : "";
        el.classList.add("rv-brand-mark");
        el.innerHTML = `<span class="rv-brand-reel${spin}" style="position:absolute;inset:0">${BRAND.reel}</span><span class="rv-brand-hub" style="position:absolute;inset:0">${BRAND.hub}</span>`;
      }
    });
  }
  window.rvHydrateIcons = hydrateIcons;

  function wireInteractiveControls(root) {
    const scope = root || document;

    /* Switches */
    scope.querySelectorAll('.rv-switch[data-auto="true"]').forEach((sw) => {
      sw.addEventListener("click", () => {
        if (sw.disabled) return;
        const next = sw.getAttribute("aria-checked") !== "true";
        sw.setAttribute("aria-checked", String(next));
      });
    });

    /* Toggle Chips */
    scope.querySelectorAll('.rv-chip[data-auto="true"]').forEach((chip) => {
      chip.addEventListener("click", () => {
        if (chip.disabled) return;
        const next = chip.getAttribute("aria-pressed") !== "true";
        chip.setAttribute("aria-pressed", String(next));
      });
    });

    /* Segmented Tabs (click + roving arrow keys) */
    scope.querySelectorAll('.rv-segmented[data-auto="true"]').forEach((bar) => {
      const tabs = Array.from(bar.querySelectorAll('[role="tab"]'));
      function select(tab) {
        if (tab.disabled) return;
        tabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
        bar.dispatchEvent(new CustomEvent("rv-tab-change", { detail: { value: tab.dataset.value || tab.textContent.trim(), index: tabs.indexOf(tab) } }));
      }
      tabs.forEach((tab, idx) => {
        tab.addEventListener("click", () => select(tab));
        tab.addEventListener("keydown", (e) => {
          let nextIdx = null;
          if (e.key === "ArrowRight") nextIdx = (idx + 1) % tabs.length;
          else if (e.key === "ArrowLeft") nextIdx = (idx - 1 + tabs.length) % tabs.length;
          else if (e.key === "Home") nextIdx = 0;
          else if (e.key === "End") nextIdx = tabs.length - 1;
          if (nextIdx !== null) {
            e.preventDefault();
            tabs[nextIdx].focus();
            select(tabs[nextIdx]);
          }
        });
      });
    });

    /* Track Sliders */
    scope.querySelectorAll(".rv-slider input[type='range']").forEach((range) => {
      const wrap = range.closest(".rv-slider");
      const outId = range.dataset.output;
      const suffix = range.dataset.suffix || "%";
      function sync() {
        const min = parseFloat(range.min || "0");
        const max = parseFloat(range.max || "100");
        const val = parseFloat(range.value || "0");
        const pct = ((val - min) / (max - min)) * 100;
        wrap.style.setProperty("--val", pct + "%");
        if (outId) {
          const out = document.getElementById(outId);
          if (out) out.textContent = Math.round(val) + suffix;
        }
      }
      sync();
      range.addEventListener("input", sync);
    });

    /* Click-to-copy badges */
    scope.querySelectorAll("[data-copy]").forEach((el) => {
      el.addEventListener("click", () => {
        const text = el.dataset.copy;
        if (navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(text).catch(() => {});
        }
        showToast(`已复制 ${text}`);
      });
    });

    /* Native <dialog> openers/closers */
    scope.querySelectorAll("[data-open-dialog]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const dlg = document.getElementById(btn.dataset.openDialog);
        if (dlg && typeof dlg.showModal === "function") dlg.showModal();
      });
    });
    scope.querySelectorAll("[data-close-dialog]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const dlg = btn.closest("dialog");
        if (dlg) dlg.close();
      });
    });
    scope.querySelectorAll("dialog.rv-dialog").forEach((dlg) => {
      dlg.addEventListener("click", (e) => {
        if (e.target === dlg) dlg.close();
      });
    });
  }

  document.addEventListener("DOMContentLoaded", () => {
    mountDocHeader();
    hydrateIcons(document);
    wireInteractiveControls(document);
  });
})();
