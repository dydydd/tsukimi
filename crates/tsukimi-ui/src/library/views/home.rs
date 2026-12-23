//! The home page: Continue Watching and Next Up first, then the library entry
//! points and one "Latest" rail per library.
//!
//! # Hierarchy
//!
//! The shelves a user opens Home for come first. Library tiles are a compact
//! shortcut band rather than the page's opening statement, and they used to sit
//! above the resume rows at 208 px each, pushing the reason for the visit below
//! the fold.
//!
//! Home is a browsing page. Every card — including one in Continue Watching —
//! opens the item's detail page; there is no playback entry point here.
//!
//! # Caching and repaint cost
//!
//! The GTK page cached each shelf and, on return, painted the old data before
//! refreshing. This port does the same with
//! [`LibraryCache`](super::super::cache::LibraryCache): a new HomeView
//! starts from the session's cached shelves (no spinner), then refreshes behind
//! the visible content. The shelf data is stored as `Arc<[MediaItem]>`, so a
//! repaint clones pointers rather than a hundred items.
//!
//! The vertical page is a GPUI virtual `list`: only shelves intersecting the
//! viewport are rebuilt. That keeps a server with many libraries from turning a
//! fast scroll into a full-page element rebuild every frame.

use std::{
    collections::HashMap,
    sync::Arc,
};

use futures_util::StreamExt;
use gpui::{
    AnyElement,
    App,
    Context,
    Div,
    IntoElement,
    ListAlignment,
    ListState,
    Render,
    SharedString,
    Window,
    div,
    list,
    prelude::*,
    px,
};
use tsukimi_core::{
    client::{
        ImageOptions,
        ImageSource,
        JellyfinClient,
        runtime,
    },
    models::{
        MediaItem,
        View,
    },
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use super::super::{
    cache::ShelfKey,
    data::{
        Load,
        RetryGate,
        Session,
    },
    nav::Nav,
    widgets::{
        self,
        CardShape,
        Rail,
    },
};
use crate::theme::{
    PAGE_GUTTER,
    SPACE_1,
    SPACE_6,
    SPACE_8,
    Theme,
};

/// Width of a library tile on Home.
///
/// Compact on purpose: the library row is an entry point, not the page's
/// content, so it takes one short band above the shelves rather than a wall of
/// 208 px tiles that pushed Continue Watching below the fold.
const LIBRARY_CARD_SIZE: f32 = 152.0;
const RAIL_CARD_WIDTH: f32 = 200.0;
/// Width of a landscape card in a "Latest" rail. 16:9, so 288 × 162.
const RAIL_BACKDROP_CARD_WIDTH: f32 = 288.0;
/// Width of a card in Continue Watching / Next Up.
///
/// Larger than a Latest rail: this is the shelf a user opens Home for, and an
/// episode's title and its series' name need the room. 16:9 — 320 × 180 — with
/// the progress line inside the artwork.
const PLAYABLE_CARD_WIDTH: f32 = 320.0;
const SHELF_LIMIT: u32 = 12;
const CARD_GAP: f32 = 16.0;
/// An in-memory shelf is reused for this long before a background refresh is
/// allowed to hit the network again. Long enough that flipping between Home and
/// a detail page does not refetch, short enough for resume state to feel live.
const REFRESH_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
/// How many libraries' Latest shelves are in flight at once. One per library
/// would open a request for every collection on a big server; one at a time
/// would make the page wait for the sum of them.
const MAX_CONCURRENT_LIBRARIES: usize = 4;

/// The width a horizontal rail can use before its own scroll container has been
/// measured.
///
/// The page sits inside the shell's content region but does not know whether the
/// sidebar is expanded. Subtracting it whenever the window is wide enough to
/// dock it is the conservative choice: a collapsed sidebar only widens the row,
/// which [`widgets::row_viewport`] covers with one extra card, while
/// overestimating would leave a blank strip on the first frame.
fn estimated_rail_viewport(viewport: f32) -> f32 {
    let viewport = viewport.max(0.0);
    let content = super::super::shell::content_width(viewport, false);
    (content - 2.0 * PAGE_GUTTER).max(0.0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LibraryRef {
    id: String,
    name: String,
    collection: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShelfKind {
    Resume,
    NextUp,
}

struct PlayableShelf {
    title: String,
    items: Arc<[MediaItem]>,
    kind: ShelfKind,
    merged: bool,
    scroll: gpui::ScrollHandle,
}

impl PlayableShelf {
    /// The listing a "More" press opens, or `None` for a shelf that has no page
    /// of its own.
    ///
    /// The merged flag travels with the route: a "More" from the merged shelf
    /// must open the merged listing, or it would show fewer rows than the one it
    /// came from.
    fn more_route(&self) -> Option<super::super::router::Route> {
        match self.kind {
            ShelfKind::NextUp => Some(super::super::router::Route::NextUp {
                merged: self.merged,
            }),
            ShelfKind::Resume => None,
        }
    }
}

struct HomeRail {
    title: String,
    items: Arc<[MediaItem]>,
    shape: CardShape,
    scroll: gpui::ScrollHandle,
    more: Option<super::super::router::Route>,
}

/// One virtual-list row. Built once per fetch, not once per repaint.
enum HomeSection {
    Libraries {
        libraries: Arc<[LibraryRef]>,
        scroll: gpui::ScrollHandle,
    },
    Playable(PlayableShelf),
    Rail(HomeRail),
    Errors(Arc<[String]>),
    Empty,
}

struct HomeContent {
    sections: Arc<[HomeSection]>,
}

impl HomeContent {
    /// The rows for one accumulated answer.
    ///
    /// Used for the cache-only first paint and for every progressive update, so
    /// the two paths cannot disagree about which shelves exist.
    fn from_data(data: &HomeData) -> Self {
        let libraries: Vec<LibraryRef> = data
            .libraries
            .iter()
            .map(|view| LibraryRef {
                id: view.id.clone(),
                name: view.name.clone(),
                collection: view.collection_type.clone(),
            })
            .collect();

        let mut sections = Vec::new();
        // Continue Watching is the first thing on the page, and Next Up directly
        // behind it: the two shelves are the reason Home is opened, so the
        // library entry points and the Latest rails follow them. When the merged
        // shelf is in use it already contains the resume rows, and
        // `progress_shelves` returns an empty resume list, so only one of the two
        // is ever drawn.
        if !data.resume.is_empty() {
            sections.push(HomeSection::Playable(PlayableShelf {
                title: t("Continue Watching"),
                items: Arc::clone(&data.resume),
                kind: ShelfKind::Resume,
                merged: false,
                scroll: gpui::ScrollHandle::new(),
            }));
        }
        if !data.next_up.is_empty() {
            sections.push(HomeSection::Playable(PlayableShelf {
                title: if data.merged {
                    t("Continue Watching")
                } else {
                    t("Next Up")
                },
                items: Arc::clone(&data.next_up),
                kind: ShelfKind::NextUp,
                merged: data.merged,
                scroll: gpui::ScrollHandle::new(),
            }));
        }
        if !libraries.is_empty() {
            sections.push(HomeSection::Libraries {
                libraries: Arc::from(libraries),
                scroll: gpui::ScrollHandle::new(),
            });
        }
        for library in data.libraries.iter() {
            let Some(items) = data.latest.get(&library.id) else {
                continue;
            };
            if items.is_empty() {
                continue;
            }
            let collection = library.collection_type.as_deref();
            sections.push(HomeSection::Rail(HomeRail {
                title: t_fmt("Latest {library}", &[("library", &library.name)]),
                items: Arc::clone(items),
                shape: CardShape::for_collection(collection, "Video", false),
                scroll: gpui::ScrollHandle::new(),
                more: None,
            }));
        }
        // The rails keep library order even though they arrive out of order;
        // only the order within `latest_errors` follows the library list, so a
        // failed shelf is reported in the place its row would have been.
        let errors: Vec<String> = data
            .progress_errors
            .iter()
            .cloned()
            .chain(
                data.libraries
                    .iter()
                    .filter_map(|library| data.latest_errors.get(&library.id).cloned()),
            )
            .collect();
        if !errors.is_empty() {
            sections.push(HomeSection::Errors(Arc::from(errors)));
        }
        // No shelves and no libraries: the cache knows about this account but
        // the server has nothing to show, so the page says so instead of drawing
        // an empty band.
        if data.libraries.is_empty() && data.resume.is_empty() && data.next_up.is_empty() {
            sections.push(HomeSection::Empty);
        }
        Self {
            sections: Arc::from(sections),
        }
    }
}

/// Everything the home page has, as it arrives.
///
/// The progress rows and each library's latest rail are independent requests.
/// Keeping them in one value means a slow library can add its row when it lands
/// without waiting for the others, and a failed one can leave the rest alone.
#[derive(Clone, Debug, Default)]
struct HomeData {
    libraries: Arc<Vec<View>>,
    resume: Arc<[MediaItem]>,
    next_up: Arc<[MediaItem]>,
    /// True when `next_up` is the merged shelf, which already contains the
    /// resume rows; showing both would duplicate them.
    merged: bool,
    latest: HashMap<String, Arc<[MediaItem]>>,
    progress_errors: Vec<String>,
    latest_errors: HashMap<String, String>,
}

impl HomeData {
    /// A best-effort snapshot of the last visit, or `None` when no libraries
    /// have been cached for this account yet.
    fn from_cache(session: &Session, merge_resume: bool) -> Option<Self> {
        let cache = session.cache();
        let libraries = cache.libraries()?;
        let mut data = HomeData {
            libraries,
            ..Self::default()
        };

        // Prefer the merged shelf when the user has that mode on. If it is not
        // cached (the merged endpoint failed and the view fell back to two
        // separate shelves), fall back to those rather than showing only the
        // resume half.
        let merged = if merge_resume {
            cache.items(&ShelfKey::NextUp { merged: true })
        } else {
            None
        };
        if let Some(items) = merged {
            data.merged = true;
            data.next_up = items;
        } else {
            data.resume = cache.items(&ShelfKey::Resume).unwrap_or_default();
            data.next_up = cache
                .items(&ShelfKey::NextUp { merged: false })
                .unwrap_or_default();
        }
        for view in data.libraries.iter() {
            if let Some(items) = cache.items(&ShelfKey::Latest(view.id.clone())) {
                data.latest.insert(view.id.clone(), items);
            }
        }
        Some(data)
    }

    /// Whether the cache holds an answer for every shelf this page draws.
    ///
    /// A listing that landed before its progress/rails did must not count as a
    /// fresh page: the next Home would otherwise show libraries only and skip
    /// the refresh for [`REFRESH_AFTER`]. Empty shelves are cached too, so a
    /// server that really has nothing still reports complete.
    fn is_complete(&self, session: &Session, merge_resume: bool) -> bool {
        if self.libraries.is_empty() {
            return true;
        }
        let cache = session.cache();
        let progress = if merge_resume && cache.items(&ShelfKey::NextUp { merged: true }).is_some()
        {
            true
        } else {
            cache.items(&ShelfKey::Resume).is_some()
                && cache.items(&ShelfKey::NextUp { merged: false }).is_some()
        };
        progress
            && self
                .libraries
                .iter()
                .all(|view| cache.items(&ShelfKey::Latest(view.id.clone())).is_some())
    }
}

/// One progressive update from a Home refresh.
enum HomeChunk {
    Progress {
        resume: Vec<MediaItem>,
        next_up: Vec<MediaItem>,
        merged: bool,
        errors: Vec<String>,
    },
    Latest {
        library: String,
        items: Vec<MediaItem>,
    },
    LatestFailed {
        library: String,
        message: String,
    },
}

/// The resume/next-up half of a Home refresh.
///
/// A merged request is preferred when the server supports it. Its failure is not
/// fatal: the two separate endpoints still give the page a usable pair, and the
/// error is shown above the rows instead of replacing them.
async fn progress_shelves(
    client: Arc<JellyfinClient>, merge_resume: bool,
) -> (Vec<MediaItem>, Vec<MediaItem>, bool, Vec<String>) {
    let mut errors = Vec::new();
    if merge_resume {
        let cutoff = JellyfinClient::next_up_date_cutoff();
        match client.next_up_merged(SHELF_LIMIT, &cutoff).await {
            Ok(list) => return (Vec::new(), list.items, true, errors),
            Err(error) => {
                tracing::warn!("merged progress failed: {error}");
                errors.push(format!(
                    "{}: {}",
                    t("Continue Watching"),
                    super::super::data::describe(&error)
                ));
            }
        }
    }

    // Keep either shelf available when the other endpoint fails, and on Emby
    // skip the unsupported library-wide next-up endpoint entirely rather than
    // treating its Unsupported answer as a real network failure.
    let cutoff = JellyfinClient::next_up_date_cutoff();
    let resume_client = Arc::clone(&client);
    let next_client = Arc::clone(&client);
    let next_up = async move {
        if next_client.is_jellyfin() {
            next_client.next_up(SHELF_LIMIT, &cutoff).await
        } else {
            Ok(tsukimi_core::models::List::default())
        }
    };
    let (resume, next) =
        futures_util::future::join(resume_client.resume(SHELF_LIMIT), next_up).await;
    let resume = match resume {
        Ok(list) => list.items,
        Err(error) => {
            tracing::warn!("resume shelf failed: {error}");
            errors.push(format!(
                "{}: {}",
                t("Continue Watching"),
                super::super::data::describe(&error)
            ));
            Vec::new()
        }
    };
    let next = match next {
        Ok(list) => list.items,
        Err(error) => {
            tracing::warn!("next-up shelf failed: {error}");
            errors.push(format!(
                "{}: {}",
                t("Next Up"),
                super::super::data::describe(&error)
            ));
            Vec::new()
        }
    };
    (resume, next, false, errors)
}

/// One library's Latest shelf (or its live channels).
///
/// Owns its inputs so the whole fetch can be moved onto the shared runtime; see
/// [`run_on_core`].
async fn latest_shelf(
    client: Arc<JellyfinClient>, library: View,
) -> Result<Vec<MediaItem>, String> {
    let result = if library.collection_type.as_deref() == Some("livetv") {
        client.channels().await
    } else {
        client.latest(&library.id).await
    };
    result.map_err(|error| {
        tracing::warn!(library = %library.id, "latest shelf failed: {error}");
        format!(
            "{}: {}",
            t_fmt("Latest {library}", &[("library", &library.name)]),
            super::super::data::describe(&error)
        )
    })
}

/// Runs one shelf fetch on the shared tokio runtime and returns its output.
///
/// `HomeView::load` is driven by gpui's executor, which has no I/O reactor. A
/// `reqwest` call polled there panics — which phase 2 used to do, because it
/// awaited the client directly from the spawned UI task. Only the plain `Send`
/// output crosses back.
async fn run_on_core<F, T>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    runtime::spawn(future)
        .await
        .map_err(|error| super::super::data::describe(&error))
}

/// Phase 2 of a load: the progress rows and every library's Latest rail.
///
/// Each fetch is spawned onto the shared runtime, so the calling executor only
/// polls glue. The rails are capped so a server with many libraries does not
/// open a request per collection, and every answer is handed to `deliver` as
/// soon as its own request lands. `deliver` returns `false` to stop the refresh
/// (a stale answer, or a view that has been dropped).
async fn refresh_shelves<F>(
    client: Arc<JellyfinClient>, libraries: Arc<Vec<View>>, merge_resume: bool, mut deliver: F,
) -> bool
where
    F: FnMut(HomeChunk) -> bool,
{
    let progress_client = Arc::clone(&client);
    let progress = async move {
        match run_on_core(async move { progress_shelves(progress_client, merge_resume).await })
            .await
        {
            Ok((resume, next_up, merged, errors)) => HomeChunk::Progress {
                resume,
                next_up,
                merged,
                errors,
            },
            // A panicking task must not leave the page refreshing forever; it
            // is reported like any other failed shelf.
            Err(message) => HomeChunk::Progress {
                resume: Vec::new(),
                next_up: Vec::new(),
                merged: false,
                errors: vec![message],
            },
        }
    };
    let latest = futures_util::stream::iter(libraries.iter().cloned().map(|library| {
        let client = Arc::clone(&client);
        async move {
            let id = library.id.clone();
            match run_on_core(async move { latest_shelf(client, library).await }).await {
                Ok(Ok(items)) => HomeChunk::Latest { library: id, items },
                Ok(Err(message)) | Err(message) => HomeChunk::LatestFailed {
                    library: id,
                    message,
                },
            }
        }
    }))
    .buffer_unordered(MAX_CONCURRENT_LIBRARIES);
    let mut updates = Box::pin(futures_util::stream::select(
        futures_util::stream::once(progress),
        latest,
    ));
    while let Some(chunk) = updates.next().await {
        if !deliver(chunk) {
            return false;
        }
    }
    true
}

pub struct HomeView {
    nav: Nav,
    session: Session,
    merge_resume: bool,
    /// The rows as they arrived. Every network chunk updates this value and
    /// rebuilds `content` from it, so a slow shelf does not hold the page back.
    data: HomeData,
    content: Load<Arc<HomeContent>>,
    /// True while the background refresh (or the first load) is in flight.
    refreshing: bool,
    /// When the visible content last came from the network. `None` while it is
    /// cache-only.
    loaded_at: Option<std::time::Instant>,
    /// Bumped per load so an older response cannot overwrite a newer one.
    generation: u64,
    /// Render calls `load` every frame; this keeps one failure from becoming one
    /// request per frame.
    retry: RetryGate,
    /// A refresh or retry failure, shown above the page instead of replacing it.
    action_error: Option<String>,
    sections: ListState,
    _theme_watch: Option<gpui::Subscription>,
}

impl HomeView {
    pub fn new(nav: Nav, merge_resume: bool) -> Self {
        Self::build(nav, merge_resume, false)
    }

    /// A Home that paints the cached page but always refreshes it.
    ///
    /// This is what `Reload` mounts. A plain [`HomeView::new`] decides from the
    /// cache that the page is younger than [`REFRESH_AFTER`] and skips the
    /// request, which would turn the user's explicit refresh into a repaint of
    /// the very data they asked to replace.
    pub fn refreshed(nav: Nav, merge_resume: bool) -> Self {
        Self::build(nav, merge_resume, true)
    }

    fn build(nav: Nav, merge_resume: bool, refresh: bool) -> Self {
        let session = nav.session().clone();
        // Starting from the cache is what removes the "Loading…" flash on every
        // return; `load` still refreshes in the background.
        let cached = HomeData::from_cache(&session, merge_resume);
        let content = cached
            .as_ref()
            .map(|data| Arc::new(HomeContent::from_data(data)))
            .map(Load::Ready)
            .unwrap_or(Load::Idle);
        let rows = match &content {
            Load::Ready(content) => content.sections.len(),
            _ => 0,
        };
        // A cached page that is still inside the refresh window counts as just
        // loaded. This is what makes coming back to Home instant *and* quiet: the
        // old code kept this timestamp on the view, which is rebuilt on every
        // navigation, so every return refetched every shelf.
        let loaded_at = (!refresh && matches!(content, Load::Ready(_)))
            .then(|| session.cache().libraries_age())
            .flatten()
            .filter(|age| *age < REFRESH_AFTER)
            // A half-filled cache is not a fresh page: refresh it now instead
            // of leaving the missing rows absent for the whole interval.
            .filter(|_| {
                cached
                    .as_ref()
                    .is_none_or(|data| data.is_complete(&session, merge_resume))
            })
            .map(|age| std::time::Instant::now() - age);
        Self {
            nav,
            session,
            merge_resume,
            data: cached.unwrap_or_default(),
            content,
            refreshing: false,
            loaded_at,
            generation: 0,
            retry: RetryGate::default(),
            action_error: None,
            sections: ListState::new(rows, ListAlignment::Top, px(600.0)),
            _theme_watch: None,
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.refreshing || self.retry.blocked() {
            return;
        }
        let first_paint = !matches!(self.content, Load::Ready(_));
        if !first_paint
            && self
                .loaded_at
                .is_some_and(|at| at.elapsed() < REFRESH_AFTER)
        {
            return;
        }
        let Some(client) = self.session.client() else {
            if first_paint {
                self.content = Load::Failed(t("Sign in to see your library."));
            }
            return;
        };
        if first_paint {
            self.content = Load::Loading;
        }
        self.refreshing = true;
        self.action_error = None;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let epoch = self.session.cache().epoch();
        // A refresh starts from the last answer, so a shelf whose request fails
        // keeps its rows instead of disappearing for the retry window. When the
        // cache has already expired, the rows already on screen are that last
        // answer.
        if let Some(cached) = HomeData::from_cache(&self.session, self.merge_resume) {
            self.data = cached;
        } else if first_paint {
            self.data = HomeData::default();
        }
        let merge_resume = self.merge_resume && client.is_jellyfin();
        let session = self.session.clone();
        let cache = self.session.cache_handle();

        cx.spawn(async move |this, cx| {
            // Phase 1: the library list. The shell and Home both need it, so the
            // session single-flights the request and stores it in the cache.
            let force = !first_paint;
            let libraries = match session.libraries(Arc::clone(&client), force).await {
                Ok(Some(libraries)) => libraries,
                // The cache was cleared while the request was in flight; the
                // answer belongs to an account that is no longer active. Clear
                // the in-flight marker, or every later load (including the new
                // account's) would be skipped as "already refreshing".
                Ok(None) => {
                    this.update(cx, |view, _cx| view.abandon(generation)).ok();
                    return;
                }
                Err(message) => {
                    this.update(cx, |view, cx| {
                        view.fail(message, generation, epoch);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let Ok(active) = this.update(cx, |view, cx| {
                let active = view.apply_libraries(Arc::clone(&libraries), generation, epoch);
                if active {
                    cx.notify();
                }
                active
            }) else {
                return;
            };
            if !active {
                return;
            }

            // Phase 2: progress and every Latest rail, concurrently. The rails
            // are capped so one server with many libraries does not open a
            // request per collection, and each one lands in the page as soon as
            // its own answer does. `refresh_shelves` moves the fetches onto the
            // shared tokio runtime: this task runs on gpui's executor, which has
            // no I/O reactor.
            let active = refresh_shelves(
                Arc::clone(&client),
                Arc::clone(&libraries),
                merge_resume,
                |chunk| {
                    if cache.epoch() != epoch {
                        return false;
                    }
                    this.update(cx, |view, cx| {
                        let active = view.apply_chunk(chunk, generation, epoch);
                        if active {
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false)
                },
            )
            .await;
            if !active {
                this.update(cx, |view, _cx| view.abandon(generation)).ok();
                return;
            }
            this.update(cx, |view, cx| {
                view.finish(generation, epoch);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Applies one landed part of a refresh and writes it to the cache.
    ///
    /// Returns `false` when this response is stale; the caller then stops, so a
    /// request from before an account switch can neither repaint the page nor
    /// refill the new account's cache.
    fn apply_chunk(&mut self, chunk: HomeChunk, generation: u64, epoch: u64) -> bool {
        if !self.accept(generation, epoch) {
            return false;
        }
        match chunk {
            HomeChunk::Progress {
                resume,
                next_up,
                merged,
                errors,
            } => {
                let resume: Arc<[MediaItem]> = Arc::from(resume);
                let next_up: Arc<[MediaItem]> = Arc::from(next_up);
                self.data.resume = Arc::clone(&resume);
                self.data.next_up = Arc::clone(&next_up);
                self.data.merged = merged;
                self.data.progress_errors = errors;
                self.store_progress(resume, next_up, merged);
            }
            HomeChunk::Latest { library, items } => {
                let items: Arc<[MediaItem]> = Arc::from(items);
                self.data.latest.insert(library.clone(), Arc::clone(&items));
                self.data.latest_errors.remove(&library);
                self.session
                    .cache()
                    .put_items(ShelfKey::Latest(library), items);
            }
            HomeChunk::LatestFailed { library, message } => {
                // Keep the cached row (if any) and report the failure; one
                // broken library must not blank the page.
                self.data.latest_errors.insert(library, message);
            }
        }
        self.rebuild();
        true
    }

    fn apply_libraries(&mut self, libraries: Arc<Vec<View>>, generation: u64, epoch: u64) -> bool {
        if !self.accept(generation, epoch) {
            return false;
        }
        self.data.libraries = Arc::clone(&libraries);
        let known = |id: &String| libraries.iter().any(|view| &view.id == id);
        self.data.latest.retain(|id, _| known(id));
        self.data.latest_errors.retain(|id, _| known(id));
        // The same pointer the rows render from; a later Home reads it instead
        // of asking `Views` again.
        self.session.cache().put_libraries(Arc::clone(&libraries));
        self.rebuild();
        true
    }

    /// Stores the progress rows under the key their display mode reads back.
    fn store_progress(&self, resume: Arc<[MediaItem]>, next_up: Arc<[MediaItem]>, merged: bool) {
        let cache = self.session.cache();
        if merged {
            cache.put_items(ShelfKey::NextUp { merged: true }, next_up);
            // A stale separate shelf must not appear if the user turns merge
            // off before the next refresh. The Resume entry is left in place:
            // merged mode never reads it, and it is the only progress row a
            // non-merged Home would have on a fresh-library cache hit.
            cache.remove_items(&ShelfKey::NextUp { merged: false });
            return;
        }
        cache.put_items(ShelfKey::Resume, resume);
        cache.put_items(ShelfKey::NextUp { merged: false }, next_up);
        // The merged endpoint failed and the page fell back to two shelves, so
        // the previous merged answer is stale even if it is still inside its TTL.
        cache.remove_items(&ShelfKey::NextUp { merged: true });
    }

    /// Drops a response started before the current load or cache epoch.
    fn accept(&mut self, generation: u64, epoch: u64) -> bool {
        if self.generation != generation {
            return false;
        }
        if self.session.cache().epoch() == epoch {
            return true;
        }
        // The cache was cleared (account switch, sign-out, or Reload) while this
        // request was in flight. Its answer belongs to the previous session.
        self.abandon(generation);
        false
    }

    /// Clears the in-flight marker of a load whose answer belongs to another
    /// session, without touching the page.
    ///
    /// `refreshing` gates every later load, so a rejected answer must clear it:
    /// leaving it set would stop the screen, including the new account's load,
    /// from ever fetching again. A newer generation owns the flag, so an old
    /// task must not clear it either.
    fn abandon(&mut self, generation: u64) {
        if self.generation != generation {
            return;
        }
        self.refreshing = false;
        self.loaded_at = None;
    }

    fn fail(&mut self, message: String, generation: u64, epoch: u64) {
        if !self.accept(generation, epoch) {
            return;
        }
        self.refreshing = false;
        // Render retries through `load`; without this one failed request would
        // be re-issued on every frame.
        self.retry.arm();
        // A refresh failure must not replace what the user is looking at; a
        // first load has nothing else to show.
        if matches!(self.content, Load::Ready(_)) {
            self.action_error = Some(message);
        } else {
            self.content = Load::Failed(message);
        }
    }

    fn finish(&mut self, generation: u64, epoch: u64) {
        if !self.accept(generation, epoch) {
            return;
        }
        self.refreshing = false;
        self.retry.clear();
        self.loaded_at = Some(std::time::Instant::now());
    }

    fn rebuild(&mut self) {
        let content = HomeContent::from_data(&self.data);
        self.set_content(content);
    }

    fn set_content(&mut self, content: HomeContent) {
        let rows = content.sections.len();
        let current = self.sections.item_count();
        if rows > current {
            // Append instead of reset: `reset` clears the scroll anchor, which
            // would jump the page to the top each time a late shelf arrives.
            self.sections.splice(current..current, rows - current);
        } else if rows != current {
            self.sections.reset(rows);
        }
        self.content = Load::Ready(Arc::new(content));
    }

    /// Retries a failed background refresh without discarding the visible page.
    fn retry_refresh(&mut self, cx: &mut Context<Self>) {
        self.retry.clear();
        self.refreshing = false;
        self.action_error = None;
        self.load(cx);
        cx.notify();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        // An explicit retry means fresh data now. Bumping the generation and
        // clearing the cache also invalidates every in-flight request through
        // its epoch.
        self.generation = self.generation.wrapping_add(1);
        self.session.cache().clear();
        self.data = HomeData::default();
        self.content = Load::Idle;
        self.loaded_at = None;
        self.refreshing = false;
        self.retry.clear();
        self.action_error = None;
        self.load(cx);
        cx.notify();
    }

    fn render_section(
        &self, section: &HomeSection, theme: Theme, nav: &Nav, estimated_viewport: f32,
    ) -> AnyElement {
        match section {
            HomeSection::Playable(shelf) => self
                .playable_rail(shelf, theme, nav, estimated_viewport)
                .into_any_element(),
            HomeSection::Libraries { libraries, scroll } => self
                .library_row(libraries, scroll, theme, nav, estimated_viewport)
                .into_any_element(),
            HomeSection::Rail(rail) => Rail {
                title: rail.title.clone(),
                items: Arc::clone(&rail.items),
                shape: rail.shape,
                scroll: rail.scroll.clone(),
            }
            .render(
                theme,
                nav,
                px(if rail.shape == CardShape::Backdrop {
                    RAIL_BACKDROP_CARD_WIDTH
                } else {
                    RAIL_CARD_WIDTH
                }),
                estimated_viewport,
                rail.more.clone(),
            )
            .into_any_element(),
            HomeSection::Errors(errors) => div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .children(errors.iter().map(|message| {
                    div()
                        .text_sm()
                        .text_color(theme.warning)
                        .child(message.clone())
                }))
                .into_any_element(),
            HomeSection::Empty => {
                widgets::empty_block(&t("This server has nothing to show yet."), theme)
            }
        }
    }

    /// The library entry points: one short band of square tiles.
    ///
    /// Compact by design. As a 208 px row above the shelves it pushed Continue
    /// Watching below the first screen; at 152 px it reads as a shortcut row and
    /// leaves the page's height to the artwork.
    fn library_row(
        &self, libraries: &[LibraryRef], scroll: &gpui::ScrollHandle, theme: Theme, nav: &Nav,
        estimated_viewport: f32,
    ) -> Div {
        let count = libraries.len();
        let viewport =
            widgets::row_viewport(scroll, estimated_viewport, LIBRARY_CARD_SIZE, CARD_GAP);
        let window = widgets::horizontal_window(
            count,
            LIBRARY_CARD_SIZE,
            CARD_GAP,
            viewport,
            f32::from(scroll.offset().x),
            widgets::HORIZONTAL_OVERSCAN,
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(widgets::section_header(t("Library"), theme))
            .child(
                div()
                    .id("home-libraries")
                    .flex()
                    .flex_row()
                    // Cells own the gap so the virtual window's spacers can
                    // reproduce the full row width exactly.
                    .w_full()
                    .overflow_x_scroll()
                    .track_scroll(scroll)
                    .children(widgets::horizontal_strip(
                        window,
                        count,
                        LIBRARY_CARD_SIZE,
                        CARD_GAP,
                        |index| {
                            let Some(library) = libraries.get(index) else {
                                return div().into_any_element();
                            };
                            let id = library.id.clone();
                            let name = library.name.clone();
                            let collection = library.collection.clone();
                            let nav = nav.clone();
                            let cover = widgets::cached_token_image_url(
                                self.nav.session(),
                                &library.id,
                                "library-cover",
                                LIBRARY_CARD_SIZE as u32,
                                |client| {
                                    client
                                        .image_url(
                                            &ImageSource::primary(&library.id),
                                            &ImageOptions::thumb(),
                                            None,
                                        )
                                        .ok()
                                },
                            );
                            div()
                                .id(SharedString::from(format!("home-library-{index}")))
                                .aria_label(library.name.clone())
                                .w(px(LIBRARY_CARD_SIZE))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_1))
                                .cursor_pointer()
                                .child(widgets::artwork(
                                    cover,
                                    theme,
                                    px(LIBRARY_CARD_SIZE),
                                    px(LIBRARY_CARD_SIZE),
                                    &library.name,
                                    SharedString::from(format!("library-art-{index}")),
                                ))
                                // The rail names the library under its tile;
                                // without this a placeholder tile is all a user
                                // sees.
                                .child(
                                    div()
                                        .w_full()
                                        .text_sm()
                                        .text_color(theme.text_muted)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(library.name.clone()),
                                )
                                .hover(move |style| style.opacity(0.92))
                                .on_click(move |_, _, cx| {
                                    nav.library(id.clone(), name.clone(), collection.clone(), cx)
                                })
                                .into_any_element()
                        },
                    )),
            )
    }

    /// Continue Watching and Next Up.
    ///
    /// Every card is a normal [`widgets::card`], so a click opens the item's
    /// detail page exactly like a card in any other rail. There is deliberately
    /// no playback entry point here: Home is a browsing page, and a card that
    /// started a stream — or did nothing at all when the player was unavailable —
    /// was the one place where the same gesture meant two different things.
    fn playable_rail(
        &self, shelf: &PlayableShelf, theme: Theme, nav: &Nav, estimated_viewport: f32,
    ) -> Div {
        let width = PLAYABLE_CARD_WIDTH;
        let items = Arc::clone(&shelf.items);
        let count = items.len();
        let viewport = widgets::row_viewport(&shelf.scroll, estimated_viewport, width, CARD_GAP);
        let window = widgets::horizontal_window(
            count,
            width,
            CARD_GAP,
            viewport,
            f32::from(shelf.scroll.offset().x),
            widgets::HORIZONTAL_OVERSCAN,
        );

        // Next Up is a page of its own. The merged shelf opens the merged
        // listing, so "More" never shows a shorter list than the row behind it.
        let more = shelf.more_route().map(|route| {
            let nav = nav.clone();
            widgets::rail_more_button("home-next-up-more", theme, move |_, _, cx| {
                nav.go(route.clone(), cx)
            })
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .w_full()
                    .child(widgets::section_header(shelf.title.clone(), theme))
                    .when_some(more, |header, more| header.child(more)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("shelf-{}", shelf.title)))
                    .flex()
                    .flex_row()
                    .w_full()
                    .overflow_x_scroll()
                    .track_scroll(&shelf.scroll)
                    .children(widgets::horizontal_strip(
                        window,
                        count,
                        width,
                        CARD_GAP,
                        |index| match items.get(index) {
                            Some(item) => {
                                // 16:9 with its title and episode line inside the
                                // artwork, and a thin progress line under them.
                                widgets::card(item, CardShape::Backdrop, px(width), theme, nav)
                                    .into_any_element()
                            }
                            None => div().into_any_element(),
                        },
                    )),
            )
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _timer = crate::perf::time("home.render");
        self.load(cx);
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }
        let theme = *Theme::current(cx);
        // The virtual rows have not been measured on the first frame. Size
        // their rails from the window instead of asking every row for a fixed
        // twenty cards, which is a first-screenful of images per shelf.
        let estimated_viewport = estimated_rail_viewport(f32::from(window.viewport_size().width));
        let mut container = div()
            .id("home-scroll")
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden();
        match &self.content {
            Load::Idle | Load::Loading => {
                container = container.child(div().p(px(PAGE_GUTTER)).child(widgets::spinner(theme)))
            }
            Load::Failed(message) => {
                container = container.child(
                    div()
                        .p(px(PAGE_GUTTER))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(widgets::error_block(message, theme))
                        .child(widgets::ghost_button(
                            "home-retry",
                            t("Retry"),
                            theme,
                            cx.listener(|view, _, _, cx| view.retry(cx)),
                        )),
                )
            }
            Load::Ready(content) => {
                let sections = Arc::clone(&content.sections);
                if self.sections.item_count() != sections.len() {
                    self.sections.reset(sections.len());
                }
                let nav = self.nav.clone();
                let weak = cx.entity().downgrade();
                let action_error = self.action_error.clone();
                container = container.child(
                    div()
                        .flex()
                        .flex_col()
                        .size_full()
                        .px(px(PAGE_GUTTER))
                        .pt(px(SPACE_6))
                        .pb(px(SPACE_8))
                        .when_some(action_error, |body, message| {
                            body.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .pb(px(8.0))
                                    .child(div().text_sm().text_color(theme.danger).child(message))
                                    .child(widgets::ghost_button(
                                        "home-refresh-retry",
                                        t("Retry"),
                                        theme,
                                        cx.listener(|view, _, _, cx| view.retry_refresh(cx)),
                                    )),
                            )
                        })
                        .child(
                            list(
                                self.sections.clone(),
                                move |index, _window, cx: &mut App| {
                                    let Some(section) = sections.get(index) else {
                                        return div().into_any_element();
                                    };
                                    // `WeakEntity::update` needs a type context; the
                                    // HomeView entity does, and the table is rebuilt
                                    // only for the visible range.
                                    let Some(view) = weak.upgrade() else {
                                        return div().into_any_element();
                                    };
                                    let section = cx.update_entity(&view, |view, _| {
                                        view.render_section(
                                            section,
                                            theme,
                                            &nav,
                                            estimated_viewport,
                                        )
                                    });
                                    // The old flex body used a 36 px gap between
                                    // shelves; the virtual list needs it as explicit
                                    // row padding.
                                    div()
                                        .w_full()
                                        .pb(px(32.0))
                                        .child(section)
                                        .into_any_element()
                                },
                            )
                            .w_full()
                            .h_full()
                            // The list is given a definite width and height by
                            // the flex body, so `Auto` lays it out without
                            // walking every row's cards in `request_layout`.
                            // `Infer` did that *and* rendered the visible rows
                            // again in `prepaint`, on every scroll-driven
                            // repaint. The prepaint pass still measures the
                            // viewport plus the 600 px overdraw, and each
                            // scroll event extends that window, so the tail
                            // stays reachable without pre-measuring the page.
                            .with_sizing_behavior(gpui::ListSizingBehavior::Auto),
                        ),
                );
            }
        }
        container
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{
        data::test_support::FakeServer,
        nav::SharedRouter,
        router::Route,
    };
    use tsukimi_core::client::runtime;

    #[test]
    fn library_tiles_are_compact_enough_to_leave_the_shelves_above_the_fold() {
        // Smaller than a poster card on purpose; the band is a shortcut row, not
        // the page's content.
        assert!((144.0..=160.0).contains(&LIBRARY_CARD_SIZE));
        assert!(
            LIBRARY_CARD_SIZE < PLAYABLE_CARD_WIDTH,
            "Continue Watching must be the larger card"
        );
    }

    /// A Continue Watching card is 16:9, so the row reserves exactly the height
    /// of the artwork. A taller fixed box used to crop 275 px cards into 192 px
    /// frames, which cut the title off the bottom of the still.
    #[test]
    fn the_playable_card_is_landscape_and_reserves_its_own_height() {
        let height = widgets::card_height(CardShape::Backdrop, PLAYABLE_CARD_WIDTH);
        let expected = PLAYABLE_CARD_WIDTH * 9.0 / 16.0;
        assert!(
            (height - expected).abs() < 0.01,
            "expected {expected}, got {height}"
        );
    }

    /// Only Next Up has a page of its own, and the merged shelf keeps the merged
    /// flag on the way there.
    #[test]
    fn only_next_up_has_a_more_target_and_it_keeps_the_merge_mode() {
        let shelf = |kind, merged| PlayableShelf {
            title: String::new(),
            items: Arc::from(Vec::new()),
            kind,
            merged,
            scroll: gpui::ScrollHandle::new(),
        };
        assert_eq!(shelf(ShelfKind::Resume, false).more_route(), None);
        assert_eq!(
            shelf(ShelfKind::NextUp, false).more_route(),
            Some(Route::NextUp { merged: false })
        );
        assert_eq!(
            shelf(ShelfKind::NextUp, true).more_route(),
            Some(Route::NextUp { merged: true })
        );
    }

    /// The first frame must reserve the shell chrome, and the resulting window
    /// must stay near one screenful rather than the old fixed twenty cards.
    #[test]
    fn the_first_frame_rail_estimate_uses_the_window_and_leaves_no_blank_band() {
        let wide = estimated_rail_viewport(1280.0);
        // The sidebar's 200 px minimum comes off before the two page gutters.
        assert!((1015.0..=1017.0).contains(&wide), "got {wide}");

        // Below the shell breakpoint the sidebar overlays the page.
        let narrow = estimated_rail_viewport(480.0);
        assert!((415.0..=416.0).contains(&narrow), "got {narrow}");

        let handle = gpui::ScrollHandle::new();
        let viewport = widgets::row_viewport(&handle, wide, RAIL_CARD_WIDTH, CARD_GAP);
        let window = widgets::horizontal_window(
            100,
            RAIL_CARD_WIDTH,
            CARD_GAP,
            viewport,
            0.0,
            widgets::HORIZONTAL_OVERSCAN,
        );
        assert_eq!(window.start, 0);
        assert!(
            window.end <= 7,
            "a 1280 px rail should build about a screenful, got {}",
            window.end
        );
    }

    fn nav_for(session: &Session) -> Nav {
        Nav::new(SharedRouter::new(Route::Home), session.clone())
    }

    fn item(id: &str) -> MediaItem {
        MediaItem {
            id: id.into(),
            ..Default::default()
        }
    }

    /// Runs the same fetch-and-install steps `load` runs, without a gpui
    /// context. Every value comes from the fake server and every cache write
    /// goes through the production methods.
    fn load_home(view: &mut HomeView) {
        let session = view.session.clone();
        let client = session.client().expect("the fake account signs in");
        view.generation = view.generation.wrapping_add(1);
        let generation = view.generation;
        let epoch = session.cache().epoch();

        let libraries = runtime::block_on(session.libraries(Arc::clone(&client), false))
            .expect("the listing request succeeds")
            .expect("the cache epoch did not change");
        assert!(view.apply_libraries(Arc::clone(&libraries), generation, epoch));

        let merge_resume = view.merge_resume;
        assert!(runtime::block_on(refresh_shelves(
            Arc::clone(&client),
            Arc::clone(&libraries),
            merge_resume,
            |chunk| view.apply_chunk(chunk, generation, epoch),
        )));

        view.finish(generation, epoch);
    }

    /// The regression this change exists for: production never called
    /// `put_libraries`, so `from_cache` was a permanent miss. This drives the
    /// actual HTTP path and then asserts both the cache and a reopened view.
    #[test]
    fn the_network_answer_fills_the_cache_and_a_reopened_home_starts_from_it() {
        let server = FakeServer::home();
        let session = server.session();
        let mut view = HomeView::new(nav_for(&session), false);
        load_home(&mut view);

        let cache = session.cache();
        assert!(cache.libraries().is_some(), "Views must reach the cache");
        assert_eq!(
            cache.items(&ShelfKey::Resume).expect("resume cached").len(),
            1
        );
        assert_eq!(
            cache
                .items(&ShelfKey::NextUp { merged: false })
                .expect("next-up cached")
                .len(),
            1
        );
        assert_eq!(
            cache
                .items(&ShelfKey::Latest("lib-1".into()))
                .expect("latest cached")
                .len(),
            1
        );

        let content = view.content.ready().expect("the page is ready");
        assert_eq!(
            content.sections.len(),
            4,
            "libraries, resume, next-up and one Latest rail"
        );

        // A remounted Home is the real "go back" path.
        assert!(HomeData::from_cache(&session, false).is_some());
        let reopened = HomeView::new(nav_for(&session), false);
        assert!(matches!(reopened.content, Load::Ready(_)));
        assert_eq!(reopened.data.libraries.len(), 1);
        assert!(
            reopened.loaded_at.is_some(),
            "a complete cache hit needs no refresh"
        );

        // And it does not ask again.
        let client = session.client().unwrap();
        runtime::block_on(session.libraries(client, false))
            .unwrap()
            .unwrap();
        assert_eq!(
            server.count("/Views"),
            1,
            "returning to Home must reuse the cached list"
        );
    }

    /// The shell and Home both need the library list on the first frame. The
    /// session's single-flight slot must collapse that into one request.
    #[test]
    fn the_shell_and_home_share_one_libraries_request() {
        let server = FakeServer::home();
        let session = server.session();
        let client = session.client().unwrap();
        let (first, second) = runtime::block_on(async {
            futures_util::future::join(
                session.libraries(Arc::clone(&client), false),
                session.libraries(client, false),
            )
            .await
        });
        assert!(first.unwrap().is_some());
        assert!(second.unwrap().is_some());
        assert_eq!(server.count("/Views"), 1, "one listing for both callers");
    }

    /// A failed merged request falls back to the two separate shelves, and the
    /// fallback is what the cache and the page show. The stale merged entry from
    /// an earlier visit must not win the next `from_cache`.
    #[test]
    fn a_failed_merged_shelf_falls_back_and_invalidates_the_merged_cache() {
        let server = FakeServer::start(vec![
            (
                "/Views",
                200,
                r#"{"Items":[{"Name":"Shows","Id":"lib-1","CollectionType":"tvshows"}]}"#,
            ),
            (
                "Items/Resume",
                200,
                r#"{"Items":[{"Id":"resume-1","Name":"Half Watched","Type":"Episode"}]}"#,
            ),
            ("Shows/NextUp", 500, "{}"),
        ]);
        let session = server.session();
        let cache = session.cache();
        cache.put_items(
            ShelfKey::NextUp { merged: true },
            Arc::from(vec![item("old")]),
        );

        let client = session.client().unwrap();
        let views = runtime::block_on(session.libraries(client.clone(), false))
            .unwrap()
            .unwrap();
        let mut view = HomeView::new(nav_for(&session), false);
        view.generation = 1;
        assert!(view.apply_libraries(views, 1, cache.epoch()));

        let (resume, next_up, merged, errors) = runtime::block_on(progress_shelves(client, true));
        assert!(!merged, "the fallback is not a merged shelf");
        assert!(!errors.is_empty(), "the failed endpoint is reported");
        assert_eq!(resume.len(), 1);
        assert!(next_up.is_empty());
        assert!(view.apply_chunk(
            HomeChunk::Progress {
                resume,
                next_up,
                merged,
                errors,
            },
            1,
            cache.epoch(),
        ));

        assert!(cache.items(&ShelfKey::NextUp { merged: true }).is_none());
        assert_eq!(cache.items(&ShelfKey::Resume).unwrap().len(), 1);
        let data = HomeData::from_cache(&session, true).expect("cached home");
        assert!(!data.merged);
        assert_eq!(data.resume.len(), 1, "the cached fallback shows its row");
        assert!(data.progress_errors.is_empty(), "errors are not cached");
    }

    /// A library whose Latest request fails must not blank the page or hide the
    /// other libraries' rails.
    #[test]
    fn one_failed_latest_shelf_leaves_the_others_visible() {
        let server = FakeServer::start(vec![
            (
                "/Views",
                200,
                r#"{"Items":[{"Name":"Movies","Id":"good","CollectionType":"movies"},{"Name":"Shows","Id":"bad","CollectionType":"tvshows"}]}"#,
            ),
            (
                "Items/Latest",
                200,
                r#"[{"Id":"latest-1","Name":"Newest","Type":"Movie"}]"#,
            ),
        ]);
        let session = server.session();
        let client = session.client().unwrap();
        let libraries = runtime::block_on(session.libraries(client.clone(), false))
            .unwrap()
            .unwrap();

        // The fake answers every Latest call, so fail the second one explicitly
        // while keeping the first real result.
        let good = libraries.iter().find(|view| view.id == "good").unwrap();
        let bad = libraries.iter().find(|view| view.id == "bad").unwrap();
        let good_items =
            runtime::block_on(latest_shelf(Arc::clone(&client), good.clone())).unwrap();
        let failed = format!(
            "{}: server error",
            t_fmt("Latest {library}", &[("library", &bad.name)])
        );

        let mut view = HomeView::new(nav_for(&session), false);
        view.generation = 1;
        let epoch = session.cache().epoch();
        assert!(view.apply_libraries(libraries, 1, epoch));
        assert!(view.apply_chunk(
            HomeChunk::Latest {
                library: "good".into(),
                items: good_items,
            },
            1,
            epoch,
        ));
        assert!(view.apply_chunk(
            HomeChunk::LatestFailed {
                library: "bad".into(),
                message: failed.clone(),
            },
            1,
            epoch,
        ));

        let content = view.content.ready().expect("ready");
        let rails = content
            .sections
            .iter()
            .filter(|section| matches!(section, HomeSection::Rail(_)))
            .count();
        assert_eq!(rails, 1, "the working library keeps its rail");
        assert_eq!(view.data.latest_errors.get("bad"), Some(&failed));
        assert!(
            content
                .sections
                .iter()
                .any(|section| matches!(section, HomeSection::Errors(_))),
            "the failure is shown, not swallowed"
        );
    }

    /// A response that started before an account switch must not repaint the
    /// page or refill the new account's cache.
    #[test]
    fn a_response_from_before_an_account_switch_is_rejected() {
        let server = FakeServer::home();
        let session = server.session();
        let mut view = HomeView::new(nav_for(&session), false);
        let generation = view.generation;
        let epoch = session.cache().epoch();
        let client = session.client().unwrap();
        let stale = runtime::block_on(session.libraries(client, false))
            .unwrap()
            .unwrap();

        session.use_account(&server.account("u2"));
        assert_ne!(session.cache().epoch(), epoch);
        view.refreshing = true;

        assert!(!view.apply_libraries(stale, generation, epoch));
        assert!(
            session.cache().libraries().is_none(),
            "the previous account's list must not be stored"
        );
        assert!(view.data.libraries.is_empty());
        assert!(
            !view.refreshing,
            "a rejected answer must release the next load, not wedge it"
        );
        assert!(view.loaded_at.is_none());
    }

    /// A failed listing arms the retry gate: the next frames must not turn one
    /// failure into one request per frame, and the error stays on screen.
    #[test]
    fn a_failed_listing_backs_off_instead_of_retrying_every_frame() {
        let server = FakeServer::start(vec![("/Views", 500, "{}")]);
        let session = server.session();
        let mut view = HomeView::new(nav_for(&session), false);
        let client = session.client().unwrap();
        let message = runtime::block_on(session.libraries(client, false)).unwrap_err();
        assert!(session.cache().libraries().is_none());

        view.generation = 1;
        view.fail(message, 1, session.cache().epoch());
        assert!(
            matches!(view.content, Load::Failed(_)),
            "the error is shown"
        );
        assert!(view.retry.blocked(), "the next frame must not re-request");
        assert_eq!(server.count("/Views"), 1);
    }

    /// Cached content must be renderable without a network round trip and must
    /// preserve each library's own rail.
    #[test]
    fn cache_only_content_lists_every_cached_shelf() {
        let session = Session::detached();
        let views = vec![View {
            id: "lib1".into(),
            name: "Movies".into(),
            collection_type: Some("movies".into()),
            ..Default::default()
        }];
        let cache = session.cache();
        cache.put_libraries(Arc::new(views));
        cache.put_items(ShelfKey::Resume, Arc::from(vec![item("resume1")]));
        cache.put_items(
            ShelfKey::Latest("lib1".into()),
            Arc::from(vec![item("latest1")]),
        );

        let data = HomeData::from_cache(&session, false).expect("cached home");
        let content = HomeContent::from_data(&data);
        assert_eq!(content.sections.len(), 3);
        assert!(
            matches!(content.sections[0], HomeSection::Playable(_)),
            "Continue Watching comes before the library band"
        );
        assert!(matches!(content.sections[1], HomeSection::Libraries { .. }));
        assert!(matches!(content.sections[2], HomeSection::Rail(_)));
    }

    /// With nothing to resume, the library band is still the first row, and an
    /// account with neither shelves nor libraries produces the empty state
    /// rather than an empty band.
    #[test]
    fn an_empty_library_does_not_leave_a_blank_band() {
        let session = Session::detached();
        let empty = HomeContent::from_data(&HomeData::default());
        assert!(
            matches!(empty.sections.as_ref(), [HomeSection::Empty]),
            "an empty account shows the empty state only"
        );

        let cache = session.cache();
        cache.put_libraries(Arc::new(Vec::<View>::new()));
        cache.put_items(ShelfKey::Resume, Arc::from(vec![item("resume-1")]));
        let data = HomeData::from_cache(&session, false).expect("resume still renders");
        let content = HomeContent::from_data(&data);
        assert_eq!(content.sections.len(), 1);
        assert!(
            matches!(content.sections[0], HomeSection::Playable(_)),
            "a page with only a resume shelf has no empty library header"
        );
    }

    /// A listing that landed before the rest of the page is not a complete
    /// answer. Treating it as fresh would hide every progress row and rail for
    /// the whole refresh interval after a quick trip to a detail page.
    #[test]
    fn a_half_cached_home_is_not_treated_as_fresh() {
        let session = Session::detached();
        let cache = session.cache();
        cache.put_libraries(Arc::new(vec![View {
            id: "lib1".into(),
            name: "Movies".into(),
            ..Default::default()
        }]));

        let partial = HomeView::new(nav_for(&session), false);
        assert!(matches!(partial.content, Load::Ready(_)));
        assert!(
            partial.loaded_at.is_none(),
            "libraries alone must trigger the rest of the load"
        );

        cache.put_items(ShelfKey::Resume, Arc::from(Vec::<MediaItem>::new()));
        cache.put_items(
            ShelfKey::NextUp { merged: false },
            Arc::from(Vec::<MediaItem>::new()),
        );
        cache.put_items(
            ShelfKey::Latest("lib1".into()),
            Arc::from(Vec::<MediaItem>::new()),
        );
        let complete = HomeView::new(nav_for(&session), false);
        assert!(
            complete.loaded_at.is_some(),
            "empty shelves are still a complete answer"
        );
    }

    /// An empty account must not produce a renderable page from a half-cache;
    /// the caller keeps its spinner until the first network answer.
    #[test]
    fn cache_without_libraries_is_not_a_hit() {
        let session = Session::detached();
        session
            .cache()
            .put_items(ShelfKey::Resume, Arc::from(vec![item("orphan")]));
        assert!(HomeData::from_cache(&session, false).is_none());
    }

    /// A merged cache entry is preferred when merging, but the separate rows
    /// are still usable when the merged endpoint had failed earlier.
    #[test]
    fn the_cached_progress_shelf_follows_the_merge_mode() {
        let session = Session::detached();
        let cache = session.cache();
        cache.put_libraries(Arc::new(vec![View {
            id: "lib1".into(),
            name: "Shows".into(),
            ..Default::default()
        }]));
        cache.put_items(
            ShelfKey::NextUp { merged: true },
            Arc::from(vec![item("merged")]),
        );
        cache.put_items(
            ShelfKey::Latest("lib1".into()),
            Arc::from(Vec::<MediaItem>::new()),
        );

        let merged = HomeData::from_cache(&session, true).expect("merged");
        assert!(merged.merged);
        assert_eq!(merged.next_up[0].id, "merged");
        assert!(merged.resume.is_empty());

        // A merged cache entry is not shown when the setting is off.
        let separate = HomeData::from_cache(&session, false).expect("separate");
        assert!(!separate.merged);
        assert!(separate.next_up.is_empty());
    }

    /// Polls `future` on this thread with no tokio reactor installed.
    ///
    /// This is the shape of gpui's executor, and the point of the test below:
    /// polling a `reqwest` call here panics with "there is no reactor running",
    /// so a phase 2 that fetched directly on its caller's executor cannot pass.
    fn without_tokio<F: std::future::Future>(future: F) -> F::Output {
        struct Unpark(std::thread::Thread);

        impl std::task::Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }

        let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut context = std::task::Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut context) {
                std::task::Poll::Ready(value) => return value,
                std::task::Poll::Pending => {
                    std::thread::park_timeout(std::time::Duration::from_millis(20))
                }
            }
        }
    }

    /// Phase 2 must fetch off the executor that polls it.
    ///
    /// This drives the real two-phase path against the loopback server on a bare
    /// futures executor: `load`'s phase 1 listing and every phase 2 shelf. The
    /// requests only succeed because they cross to the shared tokio runtime; a
    /// direct `reqwest` call would panic here.
    #[test]
    fn the_second_phase_fetches_off_the_ui_executor() {
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "the test itself must not run inside a tokio context"
        );
        let server = FakeServer::home();
        let session = server.session();
        let client = session.client().expect("the fake account signs in");

        let libraries = without_tokio(session.libraries(Arc::clone(&client), false))
            .expect("the listing request succeeds")
            .expect("the cache epoch did not change");
        assert_eq!(libraries.len(), 1);

        let mut chunks = Vec::new();
        let complete = without_tokio(refresh_shelves(
            Arc::clone(&client),
            Arc::clone(&libraries),
            false,
            |chunk| {
                assert!(
                    tokio::runtime::Handle::try_current().is_err(),
                    "a chunk must be delivered on the caller's executor"
                );
                chunks.push(chunk);
                true
            },
        ));

        assert!(complete, "every shelf must be delivered");
        assert_eq!(
            chunks.len(),
            1 + libraries.len(),
            "the progress rows plus one Latest rail per library"
        );
        assert!(
            chunks.iter().any(|chunk| matches!(
                chunk,
                HomeChunk::Progress {
                    resume,
                    next_up,
                    merged,
                    errors,
                } if resume.len() == 1 && next_up.len() == 1 && !merged && errors.is_empty()
            )),
            "the progress chunk must carry the real rows"
        );
        assert!(
            chunks.iter().any(|chunk| matches!(
                chunk,
                HomeChunk::Latest { library, items } if library == "lib-1" && items.len() == 1
            )),
            "the Latest rail must carry the real items"
        );
        assert_eq!(server.count("Items/Resume"), 1);
        assert_eq!(server.count("Items/Latest"), 1);
    }

    /// `Reload` remounts Home with [`HomeView::refreshed`]; the cached page is
    /// painted, but the page must still fetch. A plain remount would treat the
    /// warm cache as "just loaded" and turn the explicit refresh into a no-op.
    #[test]
    fn an_explicit_reload_paints_the_cache_and_still_refreshes() {
        let session = Session::detached();
        let cache = session.cache();
        cache.put_libraries(Arc::new(vec![View {
            id: "lib1".into(),
            name: "Movies".into(),
            collection_type: Some("movies".into()),
        }]));
        cache.put_items(ShelfKey::Resume, Arc::from(Vec::<MediaItem>::new()));
        cache.put_items(
            ShelfKey::NextUp { merged: false },
            Arc::from(Vec::<MediaItem>::new()),
        );
        cache.put_items(
            ShelfKey::Latest("lib1".into()),
            Arc::from(Vec::<MediaItem>::new()),
        );

        let warm = HomeView::new(nav_for(&session), false);
        assert!(matches!(warm.content, Load::Ready(_)));
        assert!(
            warm.loaded_at.is_some(),
            "a complete, young cache needs no refresh"
        );

        let reloaded = HomeView::refreshed(nav_for(&session), false);
        assert!(
            matches!(reloaded.content, Load::Ready(_)),
            "the cached page is still painted"
        );
        assert!(
            reloaded.loaded_at.is_none(),
            "an explicit reload always refetches"
        );
    }

    /// A rejected answer must release the in-flight gate. Leaving it set stopped
    /// every later `load` — including the new account's — from ever running.
    #[test]
    fn an_abandoned_load_releases_the_in_flight_gate() {
        let session = Session::detached();
        let mut view = HomeView::new(nav_for(&session), false);
        view.generation = 3;
        view.refreshing = true;
        view.loaded_at = Some(std::time::Instant::now());

        view.abandon(3);
        assert!(
            !view.refreshing,
            "the next frame must be able to load again"
        );
        assert!(view.loaded_at.is_none());

        // A load started afterwards owns the flag; the older task must not clear it.
        view.generation = 4;
        view.refreshing = true;
        view.abandon(3);
        assert!(view.refreshing, "an old task must not cancel the new load");
    }

    /// A window whose whole content is the Home page under test.
    struct HomeHost {
        view: gpui::Entity<HomeView>,
    }

    impl Render for HomeHost {
        fn render(
            &mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>,
        ) -> impl IntoElement {
            div().size_full().child(self.view.clone())
        }
    }

    /// The regression this guards: a Continue Watching card used to start (or
    /// silently fail to start) playback, so the same gesture meant one thing on
    /// Home and another everywhere else. Every ordinary card on Home now opens
    /// the detail page for its own item.
    #[gpui::test]
    fn a_continue_watching_card_opens_its_detail_page(cx: &mut gpui::TestAppContext) {
        use gpui::{
            Modifiers,
            VisualTestContext,
        };

        // Rendering reads the palette from the `Theme` global; a test window does
        // not install one itself.
        cx.update(|cx| Theme::set(cx, Theme::for_mode(crate::theme::Mode::Dark)));

        let server = FakeServer::home();
        let session = server.session();
        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), session.clone());
        let mut view = HomeView::new(nav, false);
        load_home(&mut view);
        assert!(
            matches!(view.content.ready(), Some(content) if matches!(
                content.sections.first(),
                Some(HomeSection::Playable(_))
            )),
            "the fixture must put Continue Watching first"
        );

        let view = cx.update(|cx| cx.new(|_| view));
        let window = cx.add_window(|_, _| HomeHost { view: view.clone() });
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.refresh();
            cx.refresh_windows();
        });

        let bounds = visual
            .debug_bounds("card-resume-1")
            .expect("the continue-watching card is painted");
        visual.simulate_click(bounds.center(), Modifiers::none());
        visual.run_until_parked();

        assert_eq!(
            router.current(),
            Some(Route::Detail {
                id: "resume-1".into()
            }),
            "a resume card must open its item, not a player"
        );
    }
}
