# Cinematic Desktop — DESIGN.md

> Cross-platform Cinematic Media Player Design System
> Version: 1.1
> Platforms: Windows / Linux / macOS
> Design Inspiration: Apple TV + Infuse
> Application: Emby / Jellyfin Desktop Client

---

## 1. Design Philosophy

### 1.1 Product Positioning

Build a premium, cinematic desktop media player for Emby and Jellyfin.

The application should feel like a dedicated entertainment product rather than a traditional desktop file manager or web-based administration dashboard.

The experience combines:

- Apple TV: Cinematic presentation, immersive artwork, visual hierarchy.
- Infuse: Rich media library, metadata presentation, playback experience.
- Native Desktop: Keyboard navigation, window management, accessibility and platform integration.

### 1.2 Core Principles

1. Content First — Movie artwork and metadata are the primary visual elements.
2. Immersive — Minimize unnecessary UI chrome and maximize cinematic space.
3. Elegant — Use restrained colors, subtle animations and carefully controlled typography.
4. Functional — Every visual element must have a clear interaction purpose.
5. Consistent — Maintain a unified design language across Windows, Linux and macOS.
6. Native — Respect platform-specific behaviors without compromising the shared visual identity.

### 1.3 Design Keywords

`Cinematic` · `Immersive` · `Minimal` · `Premium` · `Elegant` · `Fluid` · `Content-driven`

---

## 2. Global Visual Language

### 2.1 Color System

Use a dark-first design system.

The interface should use neutral dark backgrounds to allow movie posters and backdrops to become the primary source of color.

#### Background Colors

| Token | Value | Usage |
|---|---|---|
| background | #09090B | Main application background |
| background-secondary | #111114 | Secondary surfaces |
| surface | #18181B | Cards and panels |
| surface-elevated | #222226 | Dialogs and popovers |
| surface-hover | #2B2B30 | Hover states |
| surface-active | #34343A | Active states |

#### Text Colors

| Token | Value | Usage |
|---|---|---|
| text-primary | #FAFAFA | Primary text |
| text-secondary | #A1A1AA | Secondary text |
| text-tertiary | #71717A | Supporting information |
| text-disabled | #52525B | Disabled elements |

#### Accent Colors

| Token | Value | Usage |
|---|---|---|
| accent | #E5E5E5 | Primary interactive elements |
| accent-hover | #FFFFFF | Hover emphasis |
| success | #22C55E | Successful operations |
| warning | #F59E0B | Warnings |
| danger | #EF4444 | Errors and destructive actions |

Accent colors should remain restrained. Do not introduce excessive colorful gradients or neon effects.

The default palette is the dark one with the neutral accent. A tinted accent is
opt-in: a coloured default makes every screen look like a different product, and
artwork — not chrome — is where colour belongs.

Theme mode and accent colour apply live: a change in Settings repaints the open
window through the `Theme` global, so no view may cache a palette it cannot
refresh. The window titlebar is the one exception — client-side decorations are
decided when the window is created, so that toggle still needs a reopen.

### 2.2 Typography

Use native system fonts with appropriate fallbacks.

| Platform | Preferred Font |
|---|---|
| Windows | Segoe UI Variable |
| macOS | SF Pro |
| Linux | Inter / Noto Sans |

Typography scale:

| Style | Size | Weight |
|---|---:|---:|
| Display | 48px | 700 |
| Heading 1 | 32px | 700 |
| Heading 2 | 24px | 600 |
| Heading 3 | 20px | 600 |
| Body | 14px | 400 |
| Secondary | 13px | 400 |
| Caption | 12px | 400 |

Rules:
- Use clear typographic hierarchy.
- Movie titles should be visually prominent.
- Metadata should never compete with titles.
- Avoid excessive uppercase text.
- Support Chinese, Japanese, Korean and other Unicode languages.
- Prevent text clipping and unexpected font substitution.

### 2.3 Spacing

Use a consistent 4px spacing system.

| Token | Value |
|---|---:|
| space-1 | 4px |
| space-2 | 8px |
| space-3 | 12px |
| space-4 | 16px |
| space-5 | 20px |
| space-6 | 24px |
| space-8 | 32px |
| space-10 | 40px |
| space-12 | 48px |
| space-16 | 64px |

### 2.4 Radius

| Component | Radius |
|---|---:|
| Small buttons | 8px |
| Input fields | 10px |
| Cards | 12px |
| Dialogs | 16px |
| Large panels | 20px |
| Pills | 999px |

### 2.5 Shadows and Effects

Use subtle depth rather than heavy shadows.

- Dialogs: soft ambient shadow.
- Cards: minimal shadow.
- Hover: slight elevation and scale.
- Background artwork: controlled blur and gradient overlays.
- Avoid excessive glassmorphism.
- Use transparency only where it improves visual hierarchy.

---

## 3. Application Layout

### 3.1 Main Window

The application should use a flexible desktop layout.

Do not force a traditional permanently visible left sidebar.

Primary navigation should be positioned at the top.

Layout structure:

- Top Navigation: Brand, server selector, navigation, search and profile.
- Main Content: Full-width content area.
- Floating Controls: Contextual actions and playback controls.
- Overlay Layer: Dialogs, menus and notifications.

The window has two states, and a page belongs to exactly one of them:

- **Browsing** — top navigation, content, and, while something is playing, a
  minimised player bar floating above the bottom edge.
- **Playing** — the player takes the whole window. No navigation bar above the
  picture, no content behind it. Controls auto-hide over the video.

Moving between the two never interrupts the stream: the same playback session
simply changes what is on screen.

One page, one title. A screen titles itself as part of its own composition; the
navigation bar says where you are and the page says what it is. Do not repeat a
route name in a second header above the content.

Reading-width pages (settings, forms, dialogs) are bounded to a centred column
of roughly 920 px. Full-bleed forms read as an unfinished layout, not as a
feature.

### 3.2 Top Navigation

The navigation bar should be compact and visually unobtrusive.

Elements:

1. Application logo.
2. Server selector pill.
3. Home.
4. Movies.
5. TV Shows.
6. Collections.
7. Search.
8. User avatar / settings.

Navigation requirements:

- Server selector should be positioned near the upper-left corner.
- Current server should be identifiable without taking up excessive space.
- Navigation should remain visually secondary to content.
- Support responsive behavior when the window becomes narrow.
- Avoid unnecessary borders and heavy backgrounds.

Details:

- History (back / forward) lives in the bar, next to the brand, not in a second
  header above the content.
- The current section is marked by text colour and a 2 px underline, not by a
  filled pill: a permanent highlight competes with artwork for attention.
- Settings is a gear icon at the right edge. A label that never changes what it
  does is only width.

### 3.3 Responsive Window Behavior

Support:

- Large desktop windows.
- Standard laptop windows.
- Narrow application windows.
- Full-screen mode.

Do not simply scale the entire interface down.

Instead:
- Reduce the number of visible poster columns.
- Collapse secondary navigation.
- Reflow metadata.
- Preserve readable text.
- Keep essential playback controls accessible.

---

## 4. Home Page

### 4.1 Hero Section

The home page should open with a cinematic featured title.

Elements:

- Full-width backdrop artwork.
- Large movie or series title.
- Short description.
- Release year.
- Genre.
- Rating.
- Primary Play button.
- Secondary Details button.

Visual behavior:

- Artwork should cover the available hero area.
- Apply a dark gradient from the bottom and left.
- Keep text readable.
- Avoid placing excessive information over artwork.
- Use subtle transitions between featured titles.

Fallback when an item has no backdrop — which is common on a small library, and
is the normal case for a first run:

- Use a compact band with a soft gradient and the poster beside the text rather
  than an empty black rectangle.
- The layout must still read as a hero: title, metadata, two-line overview,
  Play and Details.

Featured titles switch through a row of thumbnails below the hero (at most six),
preferring items that do have a backdrop.

### 4.2 Continue Watching

Position Continue Watching prominently below the hero.

Card elements:

- Poster or landscape artwork.
- Movie title.
- Episode information.
- Playback progress.
- Remaining duration.

Interaction:

- Resume playback.
- Show playback progress.
- Provide contextual actions.
- Allow removing an item from the list.

### 4.3 Content Rows

Recommended rows:

- Continue Watching
- Recently Added Movies
- Recently Added TV Shows
- Recommended
- Favorites
- Recently Played
- Collections

Each row should have:

- Section title.
- Optional description.
- Horizontal scrolling.
- Consistent card spacing.
- Optional View All action.

Avoid showing too many rows simultaneously.

---

## 5. Media Library

### 5.1 Movie Library

The movie library should prioritize artwork.

Support:

- Poster grid.
- Landscape artwork.
- Sorting.
- Filtering.
- Search.
- Genre selection.
- Year selection.
- Resolution filtering.
- Watched / Unwatched filtering.

Poster cards should include:

- Poster image.
- Title.
- Release year.
- Optional watched indicator.
- Optional favorite indicator.

Do not display excessive metadata directly on posters.

### 5.2 TV Show Library

Use poster-based navigation.

TV show cards should display:

- Poster.
- Title.
- Release year.
- Optional progress indicator.

The library should distinguish between:

- TV Shows.
- Seasons.
- Episodes.

### 5.3 Collections

Collections should use cinematic artwork and clear visual grouping.

Support:
- Custom collections.
- Server collections.
- Favorites.
- User-created playlists where supported.

### 5.4 Filtering and Sorting

Filtering should use compact popovers or dedicated filter panels.

Do not create an oversized filter sidebar by default.

---

## 6. Media Detail Page

### 6.1 Movie Details

The movie detail page should provide an immersive cinematic experience.

Layout:

1. Full-width backdrop.
2. Movie title.
3. Release year.
4. Runtime.
5. Rating.
6. Genre.
7. Overview.
8. Primary Play button.
9. Version selector.
10. Audio and subtitle information.
11. Cast and crew.
12. Recommendations.

The poster sits beside the title block over the backdrop rather than being
dropped: the detail page of a film should show the film's own artwork even when
the server has no backdrop for it. Without a backdrop the hero is a compact band
with the poster and the text side by side.

Administrative actions (identify, edit metadata, missing episodes) belong in an
overflow menu behind the primary actions, not beside them. They are used rarely
and should not compete with Play.

### 6.2 TV Show Details

The TV show detail page should include:

- Backdrop artwork.
- Show title.
- Overview.
- Release information.
- Total seasons.
- Continue Watching.
- Season selector.
- Episode list.
- Related content.

### 6.3 Episode Details

Episode cards should display:

- Episode thumbnail.
- Episode number.
- Title.
- Duration.
- Overview.
- Playback progress.

---

## 7. Multi-Server and Media Version System

This is a core product capability.

### 7.1 Multi-Server Management

Support multiple Emby and Jellyfin servers.

The interface should:

- Display the active server.
- Allow switching servers.
- Support different user accounts.
- Show connection status.
- Handle unavailable servers gracefully.
- Preserve server-specific settings.

Server selection should use a compact popover rather than a permanent sidebar.

### 7.2 Media Deduplication

Where supported by metadata and matching rules, consolidate identical titles from multiple servers.

The detail page should present available sources as different playback versions.

Never assume that identical titles always represent identical media.

### 7.3 Version Selector

Display:

- Server name.
- Resolution.
- Video codec.
- HDR / Dolby Vision information where available.
- Audio codec.
- File size where available.
- Container format.

Example:

| Version | Resolution | Video | Audio |
|---|---|---|---|
| Version A | 4K | HEVC HDR | TrueHD |
| Version B | 1080p | H.264 | DTS |
| Version C | 4K | AV1 | EAC3 |

Only display technical information supplied by the server or media metadata.

The selected version should be visually identifiable.

Allow users to choose a preferred version and remember their selection where appropriate.

---

## 8. Video Player

### 8.1 Player Philosophy

The player should be immersive and distraction-free.

Playback controls should disappear automatically when inactive.

### 8.2 Playback Controls

Controls:

- Play / Pause.
- Seek backward.
- Seek forward.
- Timeline.
- Volume.
- Full-screen.
- Audio track selection.
- Subtitle selection.
- Playback speed.
- Next episode.
- Player settings.

### 8.3 Timeline

The timeline should support:

- Current playback position.
- Total duration.
- Hover preview where supported.
- Seek interaction.
- Buffered progress.
- Chapter markers where supported.

### 8.4 Playback Information

Provide an optional playback information panel.

Display available information such as:

- Current resolution.
- Video codec.
- Audio codec.
- HDR status.
- Playback method.
- Direct Play / Direct Stream / Transcoding.
- Server connection information.

Do not overwhelm the default playback interface with technical details.

### 8.5 Full-Screen Mode

Full-screen playback should:

- Hide application navigation.
- Keep controls centered or positioned near the bottom.
- Support keyboard shortcuts.
- Support audio and subtitle menus.
- Respect display aspect ratio.
- Handle multiple monitors.

### 8.6 Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| Space | Play / Pause |
| Left Arrow | Seek backward |
| Right Arrow | Seek forward |
| Up Arrow | Increase volume |
| Down Arrow | Decrease volume |
| F | Toggle fullscreen |
| M | Mute |
| Esc | Exit fullscreen / Close overlay |
| J | Previous seek interval |
| L | Next seek interval |

Shortcuts must not conflict with platform-specific system shortcuts.

Esc has one more step, in this order: leave full screen, close an open menu,
then minimise the player back to the library.

### 8.7 Minimised Playback

Playback has two presentations of one session:

**Full player** — the whole window, as described above. It is what pressing Play
opens, and it takes keyboard focus so Space, the arrows and Esc work without
clicking the picture first. A top strip carries the way back out (Minimize) and
the title.

**Minimised bar** — a floating 64 px row above the bottom edge while the user
browses:

- Play / pause.
- Title over a hairline progress line.
- Position / duration.
- Expand (back to the full player).
- Close (stop playback and remove the bar).

The bar is a control surface, never a video surface: a picture scaled into a
64 px strip is unreadable, and the full player's control row does not fit in one.
While minimised, the renderer is not pumped — audio and position continue, and
frames cost nothing.

A stream that fails to start stays minimised: the bar reports the reason and can
be dismissed. A full-window error pane over a library the user was browsing is a
worse answer.

---

## 9. Components

### 9.1 Buttons

Button types:

- Primary.
- Secondary.
- Ghost.
- Icon.
- Destructive.

Buttons should have:

- Default state.
- Hover state.
- Pressed state.
- Focus state.
- Disabled state.
- Loading state where appropriate.

### 9.2 Media Cards

Media cards are one of the most important reusable components.

Requirements:

- Consistent artwork ratios.
- Rounded corners.
- Smooth hover transitions.
- Clear focus indicators.
- Optional progress indicator.
- Optional contextual menu.

Hover behavior:

- Slight scale increase.
- Reveal secondary actions when appropriate.
- Avoid aggressive animations.
- Never allow adjacent cards to overlap unpredictably.

### 9.3 Dialogs

Use dialogs for:

- Server management.
- Version selection.
- Playback configuration.
- Application settings.
- Confirmation actions.

Dialogs should have:

- Clear title.
- Description.
- Logical action hierarchy.
- Consistent padding.
- Keyboard accessibility.

### 9.4 Popovers

Use popovers for:

- Server switching.
- Sorting.
- Filtering.
- User menus.
- Quick playback options.

### 9.5 Notifications

Use lightweight notifications.

Examples:

- Server connected.
- Playback started.
- Favorite updated.
- Subtitle unavailable.
- Playback error.

Avoid blocking dialogs for routine notifications.

---

## 10. Interaction and Animation

### 10.1 Motion Principles

Animations should feel smooth and restrained.

Recommended durations:

| Animation | Duration |
|---|---:|
| Hover | 120ms |
| Button interaction | 100ms |
| Popover | 160ms |
| Dialog | 200ms |
| Page transition | 250ms |
| Artwork transition | 350ms |

Use natural easing curves.

Avoid:
- Excessive bouncing.
- Long transitions.
- Unnecessary parallax.
- Constant animated backgrounds.

### 10.2 Accessibility

Support:

- Keyboard navigation.
- Visible focus indicators.
- Screen readers.
- Scalable text.
- Reduced motion.
- Adequate contrast.
- Clear interaction states.

---

## 11. Cross-Platform Design

### 11.1 Windows

- Respect Windows window management.
- Support native title bar integration where appropriate.
- Support system accent color optionally.
- Follow Windows keyboard conventions.
- Support high-DPI scaling.

### 11.2 Linux

- Support Wayland and X11 where the framework permits.
- Avoid assuming a specific desktop environment.
- Support fractional scaling.
- Respect system fonts.
- Keep decorations compatible with common Linux environments.
- Avoid depending on KDE or GNOME-specific UI behavior.

### 11.3 macOS

- Respect macOS window controls.
- Support native fullscreen behavior.
- Follow standard macOS keyboard conventions.
- Support Retina displays.
- Respect system accessibility settings.

### 11.4 Shared Design Rules

The following should remain consistent across platforms:

- Color palette.
- Typography hierarchy.
- Media card design.
- Navigation structure.
- Movie detail layout.
- Player controls.
- Playback experience.

Platform-specific differences should primarily affect window management, system integration and native interaction conventions.

---

## 12. Performance Guidelines

Media applications must prioritize responsiveness.

Design requirements:

- Lazy-load poster artwork.
- Use image placeholders.
- Avoid unnecessary image decoding.
- Virtualize large media lists.
- Avoid expensive blur effects on large surfaces.
- Minimize unnecessary layout recalculation.
- Use asynchronous loading states.
- Avoid blocking the UI during server requests.
- Preserve scroll position when navigating back.

The interface should remain responsive while loading large libraries.

---

## 13. Empty, Loading and Error States

Every major page should define:

- Loading state.
- Empty state.
- Error state.
- Offline state.
- Partial data state.

Examples:

Empty library:
- Show a concise explanation.
- Offer a relevant action.
- Avoid an entirely blank screen.

Disconnected server:
- Clearly identify the unavailable server.
- Offer retry.
- Preserve cached content where possible.

Missing artwork:
- Use a consistent placeholder.
- Preserve the poster aspect ratio.

Playback failure:
- Explain the problem.
- Offer a retry or another available version when appropriate.
- Report it where the user is, not in a full-window pane: a stream that never
  started leaves the library visible and says what went wrong in the minimised
  bar (see §8.7).

---

## 14. Design Anti-Patterns

Never:

- Use a generic SaaS dashboard layout.
- Add a permanent oversized sidebar without a clear need.
- Use excessive borders around every component.
- Use bright accent colors everywhere.
- Put too much information on poster cards.
- Make every section look like a separate dashboard widget.
- Use inconsistent poster ratios.
- Use heavy glassmorphism throughout the application.
- Make hover animations excessively large.
- Hide essential actions behind multiple menus.
- Invent unsupported playback capabilities.
- Block the main interface while loading metadata.

---

## 15. Design Quality Checklist

Before completing any UI implementation, verify:

### Visual Quality
- [ ] Cinematic visual hierarchy.
- [ ] Consistent spacing.
- [ ] Consistent typography.
- [ ] Correct artwork ratios.
- [ ] Appropriate contrast.
- [ ] No unnecessary borders.
- [ ] No excessive visual effects.

### Interaction
- [ ] All buttons work.
- [ ] Keyboard navigation works.
- [ ] Hover and focus states exist.
- [ ] Dialogs and popovers behave correctly.
- [ ] Loading and error states are implemented.

### Media Experience
- [ ] Multiple servers are supported.
- [ ] Media versions can be selected.
- [ ] Playback controls are accessible.
- [ ] Audio and subtitle selection are available where supported.
- [ ] Playback progress is displayed correctly.

### Cross-Platform
- [ ] Windows layout verified.
- [ ] Linux layout verified.
- [ ] macOS layout verified.
- [ ] High-DPI behavior verified.
- [ ] Full-screen behavior verified.

---

## 16. Final Design Direction

The application should feel like a premium home theater experience running on a desktop computer.

The visual identity should be cinematic, minimal and elegant.

The main focus is always the media itself.

Apple TV provides the visual inspiration.

Infuse provides the media experience inspiration.

Native desktop applications provide the interaction foundation.

**The final goal: A beautiful, powerful and unified cross-platform desktop media experience across Windows, Linux and macOS.**
