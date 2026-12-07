//! Entity-neutral lookup state, paging, sorting, and request sequencing for GPUI dialogs.
//!
//! This module contains no GPUI types so all filtering, sorting, pagination, draft
//! preservation, and stale-response guards can be compiled and tested deterministically.

#![allow(dead_code)]

/// Entity family shown by a lookup. The dialog shell treats every kind the same.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LookupKind {
    Accounts,
    SavedGames,
    Windows,
}

impl LookupKind {
    pub fn noun(self) -> &'static str {
        match self {
            Self::Accounts => "account",
            Self::SavedGames => "saved game",
            Self::Windows => "window",
        }
    }

    pub fn plural(self) -> &'static str {
        match self {
            Self::Accounts => "accounts",
            Self::SavedGames => "saved games",
            Self::Windows => "windows",
        }
    }
}

/// Single-select is used for a target; multi-select is used for ordered groups.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SelectionMode {
    Single,
    Multi,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortDirection {
    Ascending,
    Descending,
}

impl SortDirection {
    pub fn reversed(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ascending => "ascending",
            Self::Descending => "descending",
        }
    }
}

/// Identity of one dialog opening. Issued once and never reused, so a callback
/// from a closed dialog cannot be accepted by a newer dialog whose request
/// generation happens to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(pub u64);

/// Monotonic allocator; zero is never issued and a value is never repeated.
#[derive(Clone, Debug, Default)]
pub struct SessionIds {
    next: u64,
}

impl SessionIds {
    pub fn issue(&mut self) -> SessionId {
        self.next = self.next.wrapping_add(1);
        if self.next == 0 {
            self.next = 1;
        }
        SessionId(self.next)
    }
}

/// One readable table column. `grow` is a relative width; `fixed_width` pins it.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub title: &'static str,
    pub sortable: bool,
    pub searchable: bool,
    pub grow: f32,
    pub fixed_width: Option<f32>,
}

impl Column {
    pub fn new(title: &'static str, grow: f32) -> Self {
        Self {
            title,
            sortable: true,
            searchable: true,
            grow,
            fixed_width: None,
        }
    }

    pub fn not_searchable(mut self) -> Self {
        self.searchable = false;
        self
    }

    pub fn not_sortable(mut self) -> Self {
        self.sortable = false;
        self
    }

    pub fn fixed(mut self, width: f32) -> Self {
        self.fixed_width = Some(width);
        self
    }
}

/// Presentation hint that never replaces a readable status cell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Availability {
    Available,
    Stopped,
    Unavailable,
}

/// One stable entity row. Identity is `id`; names may repeat.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub cells: Vec<String>,
    /// Human label used by the explicit Select button and accessible names.
    pub label: String,
    pub availability: Availability,
    pub selectable: bool,
}

impl Row {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        cells: Vec<String>,
        availability: Availability,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            cells,
            availability,
            selectable: true,
        }
    }

    pub fn unavailable(mut self) -> Self {
        self.selectable = false;
        self
    }
}

/// Client-side fixture data source. The dialog depends on this shape, not on
/// an account, game or window model.
#[derive(Clone, Debug, Default)]
pub struct FixtureSource {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}

impl FixtureSource {
    pub fn new(columns: Vec<Column>, rows: Vec<Row>) -> Self {
        Self { columns, rows }
    }

    /// Case-insensitive (Unicode lowercase) match over searchable columns only.
    fn matches(&self, row: &Row, needle: &str) -> bool {
        if needle.is_empty() {
            return true;
        }
        row.cells.iter().enumerate().any(|(index, cell)| {
            self.columns
                .get(index)
                .is_some_and(|column| column.searchable)
                && cell.to_lowercase().contains(needle)
        })
    }
}

/// A request that a server-backed source can implement later.
#[derive(Clone, Debug)]
pub struct LookupRequest<'a> {
    pub query: &'a str,
    pub sort_column: usize,
    pub direction: SortDirection,
    pub page: usize,
    pub page_size: usize,
}

/// The resolved page plus total metadata. `indices` refer to the source rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LookupPage {
    pub indices: Vec<usize>,
    pub total: usize,
    pub pages: usize,
    pub page: usize,
    pub page_size: usize,
    pub start: usize,
}

impl LookupPage {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// One-based inclusive range text such as `1–10 of 24`.
    pub fn range_text(&self) -> String {
        if self.total == 0 {
            return "0 of 0".to_owned();
        }
        let first = self.start + 1;
        let last = self.start + self.indices.len();
        format!("{first}–{last} of {}", self.total)
    }
}

pub const PAGE_SIZES: [usize; 3] = [10, 25, 50];
pub const DEFAULT_PAGE_SIZE: usize = 10;

/// A source that can serve one page. Fixtures filter, sort and slice in memory;
/// a future API implementation receives the same request and returns the same page.
pub trait LookupDataSource {
    fn page(&self, request: &LookupRequest<'_>) -> LookupPage;
    fn columns(&self) -> &[Column];
}

impl LookupDataSource for FixtureSource {
    fn page(&self, request: &LookupRequest<'_>) -> LookupPage {
        let needle = request.query.trim().to_lowercase();
        let mut indices: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| self.matches(row, &needle))
            .map(|(index, _)| index)
            .collect();

        if let Some(column) = self.columns.get(request.sort_column)
            && column.sortable
        {
            indices.sort_by(|left, right| {
                let left = self.rows[*left]
                    .cells
                    .get(request.sort_column)
                    .map(|cell| cell.to_lowercase())
                    .unwrap_or_default();
                let right = self.rows[*right]
                    .cells
                    .get(request.sort_column)
                    .map(|cell| cell.to_lowercase())
                    .unwrap_or_default();
                let ordering = left.cmp(&right);
                match request.direction {
                    SortDirection::Ascending => ordering,
                    SortDirection::Descending => ordering.reverse(),
                }
            });
        }

        let total = indices.len();
        let page_size = normalize_page_size(request.page_size);
        let pages = total.div_ceil(page_size).max(1);
        let page = request.page.min(pages - 1);
        let start = page * page_size;
        let end = (start + page_size).min(total);
        let indices = if start < end {
            indices[start..end].to_vec()
        } else {
            Vec::new()
        };
        LookupPage {
            indices,
            total,
            pages,
            page,
            page_size,
            start: if total == 0 { 0 } else { start },
        }
    }

    fn columns(&self) -> &[Column] {
        &self.columns
    }
}

pub fn normalize_page_size(size: usize) -> usize {
    if PAGE_SIZES.contains(&size) {
        size
    } else {
        DEFAULT_PAGE_SIZE
    }
}

/// The uncommitted choice inside one open dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Draft {
    Single(Option<String>),
    Multi(Vec<String>),
}

impl Draft {
    pub fn for_mode(mode: SelectionMode, committed: &[String]) -> Self {
        match mode {
            SelectionMode::Single => Self::Single(committed.first().cloned()),
            SelectionMode::Multi => Self::Multi(committed.to_vec()),
        }
    }

    pub fn selected_ids(&self) -> Vec<String> {
        match self {
            Self::Single(Some(id)) => vec![id.clone()],
            Self::Single(None) => Vec::new(),
            Self::Multi(ids) => ids.clone(),
        }
    }

    pub fn is_selected(&self, id: &str) -> bool {
        match self {
            Self::Single(current) => current.as_deref() == Some(id),
            Self::Multi(ids) => ids.iter().any(|item| item == id),
        }
    }

    pub fn count(&self) -> usize {
        match self {
            Self::Single(Some(_)) => 1,
            Self::Single(None) => 0,
            Self::Multi(ids) => ids.len(),
        }
    }

    pub fn select(&mut self, id: &str) {
        match self {
            Self::Single(current) => *current = Some(id.to_owned()),
            Self::Multi(ids) => {
                if !ids.iter().any(|item| item == id) {
                    ids.push(id.to_owned());
                }
            }
        }
    }

    pub fn toggle(&mut self, id: &str) {
        match self {
            Self::Single(current) => {
                *current = if current.as_deref() == Some(id) {
                    None
                } else {
                    Some(id.to_owned())
                };
            }
            Self::Multi(ids) => {
                if let Some(index) = ids.iter().position(|item| item == id) {
                    ids.remove(index);
                } else {
                    ids.push(id.to_owned());
                }
            }
        }
    }

    pub fn remove(&mut self, id: &str) {
        match self {
            Self::Single(current) => {
                if current.as_deref() == Some(id) {
                    *current = None;
                }
            }
            Self::Multi(ids) => ids.retain(|item| item != id),
        }
    }
}

/// Response state. `Failed` and `Unauthorized` are distinct from a zero-result page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Ready,
    Loading,
    Failed(String),
    Unauthorized,
}

/// Everything a response must still match before it may change the model.
/// The session prevents cross-dialog delivery; the remaining fields prevent a
/// superseded query, sort or page from overwriting the current results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestToken {
    pub session: SessionId,
    pub generation: u64,
    pub query: String,
    pub sort_column: usize,
    pub direction: SortDirection,
    pub page: usize,
    pub page_size: usize,
}

/// All dialog state: source, query, sort, page, draft and request generation.
#[derive(Clone, Debug)]
pub struct LookupModel {
    pub kind: LookupKind,
    pub mode: SelectionMode,
    pub source: FixtureSource,
    pub query: String,
    pub sort_column: usize,
    pub direction: SortDirection,
    pub page: usize,
    pub page_size: usize,
    pub draft: Draft,
    pub load: LoadState,
    pub generation: u64,
    pub stale_ignored: u32,
    pub invalid: Option<String>,
}

impl LookupModel {
    pub fn new(
        kind: LookupKind,
        mode: SelectionMode,
        source: FixtureSource,
        page_size: usize,
        committed: &[String],
    ) -> Self {
        let sort_column = source
            .columns
            .iter()
            .position(|column| column.sortable)
            .unwrap_or(0);
        Self {
            kind,
            mode,
            source,
            query: String::new(),
            sort_column,
            direction: SortDirection::Ascending,
            page: 0,
            page_size: normalize_page_size(page_size),
            draft: Draft::for_mode(mode, committed),
            load: LoadState::Ready,
            generation: 0,
            stale_ignored: 0,
            invalid: None,
        }
    }

    pub fn columns(&self) -> &[Column] {
        &self.source.columns
    }

    pub fn page(&self) -> LookupPage {
        self.source.page(&LookupRequest {
            query: &self.query,
            sort_column: self.sort_column,
            direction: self.direction,
            page: self.page,
            page_size: self.page_size,
        })
    }

    pub fn row(&self, index: usize) -> Option<&Row> {
        self.source.rows.get(index)
    }

    /// `true` when the entity family has no records at all.
    pub fn dataset_empty(&self) -> bool {
        self.source.rows.is_empty()
    }

    /// `true` when records exist but the active query matches none of them.
    pub fn no_matches(&self) -> bool {
        !self.dataset_empty() && self.page().total == 0
    }

    /// Set the query and return to page one. The draft is never changed here.
    /// Any in-flight request for the previous query is superseded.
    pub fn set_query(&mut self, query: impl Into<String>) {
        let query = query.into();
        if query == self.query {
            return;
        }
        self.query = query;
        self.page = 0;
        self.supersede_pending();
    }

    pub fn toggle_sort(&mut self, column: usize) {
        let Some(definition) = self.source.columns.get(column) else {
            return;
        };
        if !definition.sortable {
            return;
        }
        if self.sort_column == column {
            self.direction = self.direction.reversed();
        } else {
            self.sort_column = column;
            self.direction = SortDirection::Ascending;
        }
        self.page = 0;
        self.supersede_pending();
    }

    pub fn set_sort(&mut self, column: usize, direction: SortDirection) {
        if self
            .source
            .columns
            .get(column)
            .is_some_and(|definition| definition.sortable)
        {
            self.sort_column = column;
            self.direction = direction;
            self.page = 0;
            self.supersede_pending();
        }
    }

    pub fn set_page(&mut self, page: usize) {
        let pages = self.page().pages;
        let page = page.min(pages.saturating_sub(1));
        if page != self.page {
            self.page = page;
            self.supersede_pending();
        }
    }

    pub fn next_page(&mut self) {
        self.set_page(self.page + 1);
    }

    pub fn previous_page(&mut self) {
        self.set_page(self.page.saturating_sub(1));
    }

    pub fn first_page(&mut self) {
        self.set_page(0);
    }

    pub fn last_page(&mut self) {
        let pages = self.page().pages;
        self.set_page(pages.saturating_sub(1));
    }

    /// Changing the page size always returns to page one.
    pub fn set_page_size(&mut self, size: usize) {
        let size = normalize_page_size(size);
        if size == self.page_size && self.page == 0 {
            return;
        }
        self.page_size = size;
        self.page = 0;
        self.supersede_pending();
    }

    pub fn selected_ids(&self) -> Vec<String> {
        self.draft.selected_ids()
    }

    pub fn selected_count(&self) -> usize {
        self.draft.count()
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.draft.is_selected(id)
    }

    pub fn select(&mut self, id: &str) {
        self.draft.select(id);
        self.invalid = None;
    }

    pub fn toggle(&mut self, id: &str) {
        self.draft.toggle(id);
        self.invalid = None;
    }

    pub fn deselect(&mut self, id: &str) {
        self.draft.remove(id);
    }

    pub fn clear_draft(&mut self) {
        self.draft = match self.mode {
            SelectionMode::Single => Draft::Single(None),
            SelectionMode::Multi => Draft::Multi(Vec::new()),
        };
        self.invalid = None;
    }

    /// The dialog's own draft ids. Nothing is committed until the caller applies
    /// these to the parent page or form.
    pub fn draft_ids(&self) -> Vec<String> {
        self.draft.selected_ids()
    }

    /// Begin a request for the current parameters in `session` and return the
    /// token that its response must carry. An older generation, a different
    /// session, or a query/sort/page that changed since the request cannot
    /// overwrite the current state.
    pub fn begin_load(&mut self, session: SessionId) -> RequestToken {
        self.generation = self.generation.wrapping_add(1);
        self.load = LoadState::Loading;
        self.request_token(session)
    }

    /// Snapshot of everything a response has to match.
    pub fn request_token(&self, session: SessionId) -> RequestToken {
        RequestToken {
            session,
            generation: self.generation,
            query: self.query.clone(),
            sort_column: self.sort_column,
            direction: self.direction,
            page: self.page,
            page_size: self.page_size,
        }
    }

    /// Parameter changes cancel any in-flight fixture request. A real source
    /// would start a new request here; the fixture is local, so it returns to
    /// Ready and lets the stale token be rejected when it arrives.
    fn supersede_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if matches!(self.load, LoadState::Loading) {
            self.load = LoadState::Ready;
        }
    }

    fn accepts(&mut self, active: Option<SessionId>, token: &RequestToken) -> bool {
        let current = self.request_token(token.session);
        if active != Some(token.session) || current != *token {
            self.stale_ignored = self.stale_ignored.saturating_add(1);
            return false;
        }
        true
    }

    pub fn apply_success(&mut self, active: Option<SessionId>, token: &RequestToken) -> bool {
        if !self.accepts(active, token) {
            return false;
        }
        self.load = LoadState::Ready;
        true
    }

    pub fn apply_failure(
        &mut self,
        active: Option<SessionId>,
        token: &RequestToken,
        message: impl Into<String>,
    ) -> bool {
        if !self.accepts(active, token) {
            return false;
        }
        self.load = LoadState::Failed(message.into());
        true
    }

    pub fn apply_unauthorized(&mut self, active: Option<SessionId>, token: &RequestToken) -> bool {
        if !self.accepts(active, token) {
            return false;
        }
        self.load = LoadState::Unauthorized;
        true
    }

    pub fn retry(&mut self, session: SessionId) -> RequestToken {
        self.invalid = None;
        self.begin_load(session)
    }

    /// Reject a confirmed selection whose id is no longer present or is no
    /// longer selectable. The parent draft is only touched after this passes.
    pub fn validate_selection(&mut self) -> Result<Vec<String>, String> {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return Err(match self.kind {
                LookupKind::Accounts => "Choose an account first.".to_owned(),
                LookupKind::SavedGames => "Choose a saved game first.".to_owned(),
                LookupKind::Windows => "Choose a window first.".to_owned(),
            });
        }
        let problem =
            ids.iter().find_map(
                |id| match self.source.rows.iter().find(|row| &row.id == id) {
                    None => Some(format!(
                        "That {} is no longer available. Choose another {}.",
                        self.kind.noun(),
                        self.kind.noun()
                    )),
                    Some(row) if !row.selectable => Some(format!(
                        "That {} is not available to choose right now. Choose another {}.",
                        self.kind.noun(),
                        self.kind.noun()
                    )),
                    Some(_) => None,
                },
            );
        if let Some(message) = problem {
            self.invalid = Some(message.clone());
            return Err(message);
        }
        Ok(ids)
    }
}

/// Search behavior shared by the UI: trim, lowercase, Unicode-safe enough for
/// fixture titles. Kept public so the overlay and tests agree on one rule.
pub fn matches_query(cells: &[String], columns: &[Column], query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    cells.iter().enumerate().any(|(index, cell)| {
        columns.get(index).is_some_and(|column| column.searchable)
            && cell.to_lowercase().contains(&needle)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accounts() -> FixtureSource {
        let columns = vec![
            Column::new("Account", 1.4),
            Column::new("Username", 1.2),
            Column::new("Status", 0.7).fixed(90.0),
            Column::new("Group", 0.9).fixed(120.0),
        ];
        let mut rows = Vec::new();
        for number in 1..=24 {
            let alias = match number {
                2 | 4 => "Avery".to_owned(),
                3 => "Evening practice account with a deliberately long display name".to_owned(),
                _ => format!("Player {number:02}"),
            };
            let status = if number % 3 == 0 {
                "Running"
            } else {
                "Stopped"
            };
            rows.push(Row::new(
                format!("acct-{number:02}"),
                alias.clone(),
                vec![
                    alias,
                    format!("@fixture_player_{number:02}"),
                    status.to_owned(),
                    if status == "Running" {
                        "Primary"
                    } else {
                        "Ungrouped"
                    }
                    .to_owned(),
                ],
                if status == "Running" {
                    Availability::Available
                } else {
                    Availability::Stopped
                },
            ));
        }
        FixtureSource::new(columns, rows)
    }

    fn model(mode: SelectionMode, committed: &[String]) -> LookupModel {
        LookupModel::new(LookupKind::Accounts, mode, accounts(), 10, committed)
    }

    fn session() -> SessionId {
        SessionIds::default().issue()
    }

    #[test]
    fn search_is_case_insensitive_and_resets_to_first_page() {
        let mut lookup = model(SelectionMode::Single, &[]);
        lookup.set_page(1);
        lookup.set_query("PLAYER 1");
        assert_eq!(lookup.page, 0);
        assert_eq!(lookup.page().total, 10);
        assert!(lookup.page().indices.iter().all(|index| {
            let row = &lookup.source.rows[*index];
            row.cells
                .iter()
                .any(|cell| cell.to_lowercase().contains("player 1"))
        }));
    }

    #[test]
    fn search_handles_unicode_and_empty_results_distinctly() {
        let columns = vec![Column::new("Saved name", 1.0), Column::new("Game", 1.0)];
        let rows = vec![
            Row::new(
                "game-1",
                "Ånne",
                vec!["Ånne".into(), "Tōkyō arena".into()],
                Availability::Available,
            ),
            Row::new(
                "game-2",
                "Evening",
                vec!["Evening".into(), "Sample park".into()],
                Availability::Available,
            ),
        ];
        let mut lookup = LookupModel::new(
            LookupKind::SavedGames,
            SelectionMode::Single,
            FixtureSource::new(columns, rows),
            10,
            &[],
        );
        lookup.set_query("ånne");
        assert_eq!(lookup.page().total, 1);
        lookup.set_query("TŌKYŌ");
        assert_eq!(lookup.page().total, 1);
        lookup.set_query("missing");
        assert!(lookup.no_matches());
        assert!(!lookup.dataset_empty());
        lookup.source.rows.clear();
        assert!(lookup.dataset_empty());
        assert!(!lookup.no_matches());
    }

    #[test]
    fn duplicate_names_keep_stable_distinct_ids() {
        let lookup = model(SelectionMode::Single, &[]);
        let page = lookup.page();
        let av = page
            .indices
            .iter()
            .map(|index| &lookup.source.rows[*index])
            .filter(|row| row.label == "Avery")
            .collect::<Vec<_>>();
        assert_eq!(av.len(), 2);
        assert_ne!(av[0].id, av[1].id);
        let mut lookup = model(SelectionMode::Multi, &[]);
        lookup.toggle(&av[0].id);
        assert!(lookup.is_selected(&av[0].id));
        assert!(!lookup.is_selected(&av[1].id));
    }

    #[test]
    fn sorting_toggles_direction_and_preserves_draft() {
        let mut lookup = model(SelectionMode::Multi, &["acct-01".into()]);
        lookup.toggle("acct-05");
        assert_eq!(lookup.direction, SortDirection::Ascending);
        let ascending = lookup
            .page()
            .indices
            .iter()
            .map(|index| lookup.source.rows[*index].cells[0].to_lowercase())
            .collect::<Vec<_>>();
        let mut sorted = ascending.clone();
        sorted.sort();
        assert_eq!(ascending, sorted);
        lookup.toggle_sort(0);
        assert_eq!(lookup.direction, SortDirection::Descending);
        assert!(lookup.is_selected("acct-01"));
        assert!(lookup.is_selected("acct-05"));
        let descending = lookup
            .page()
            .indices
            .iter()
            .map(|index| lookup.source.rows[*index].cells[0].to_lowercase())
            .collect::<Vec<_>>();
        assert!(
            descending.windows(2).all(|pair| pair[0] >= pair[1]),
            "descending sort must be non-increasing: {descending:?}"
        );
        assert_eq!(descending.first().map(String::as_str), Some("player 24"));
        assert_eq!(lookup.selected_count(), 2);
    }

    #[test]
    fn unsortable_columns_are_ignored() {
        let mut lookup = model(SelectionMode::Single, &[]);
        lookup.source.columns[0].sortable = false;
        let before = lookup.sort_column;
        lookup.toggle_sort(0);
        assert_eq!(lookup.sort_column, before);
    }

    #[test]
    fn pagination_clamps_and_page_size_resets() {
        let mut lookup = model(SelectionMode::Single, &[]);
        assert_eq!(lookup.page().pages, 3);
        assert_eq!(lookup.page().indices.len(), 10);
        assert_eq!(lookup.page().range_text(), "1–10 of 24");
        lookup.set_page(99);
        assert_eq!(lookup.page, 2);
        assert_eq!(lookup.page().indices.len(), 4);
        assert_eq!(lookup.page().range_text(), "21–24 of 24");
        lookup.set_page_size(25);
        assert_eq!(lookup.page, 0);
        assert_eq!(lookup.page().pages, 1);
        assert_eq!(lookup.page().indices.len(), 24);
        lookup.set_page_size(17);
        assert_eq!(lookup.page_size, DEFAULT_PAGE_SIZE);
        lookup.set_page_size(50);
        assert_eq!(lookup.page_size, 50);
    }

    #[test]
    fn multi_select_survives_query_sort_and_pages_without_duplicates() {
        let mut lookup = model(SelectionMode::Multi, &[]);
        lookup.toggle("acct-01");
        lookup.set_page(1);
        lookup.toggle("acct-12");
        lookup.toggle("acct-12");
        lookup.toggle("acct-12");
        assert_eq!(lookup.selected_ids(), vec!["acct-01", "acct-12"]);
        lookup.set_query("player 0");
        assert_eq!(lookup.page, 0);
        assert_eq!(lookup.selected_count(), 2);
        lookup.toggle_sort(1);
        assert_eq!(lookup.selected_count(), 2);
        lookup.toggle_sort(1);
        assert_eq!(lookup.selected_ids(), vec!["acct-01", "acct-12"]);
        lookup.deselect("acct-01");
        assert_eq!(lookup.selected_ids(), vec!["acct-12"]);
        lookup.clear_draft();
        assert_eq!(lookup.selected_count(), 0);
    }

    #[test]
    fn single_select_replaces_the_previous_draft() {
        let mut lookup = model(SelectionMode::Single, &[]);
        lookup.select("acct-01");
        lookup.select("acct-02");
        assert_eq!(lookup.selected_ids(), vec!["acct-02"]);
        lookup.toggle("acct-02");
        assert_eq!(lookup.selected_ids(), Vec::<String>::new());
    }

    #[test]
    fn cancel_is_modelled_by_dropping_the_draft() {
        let committed = vec!["acct-04".to_owned()];
        let mut lookup = model(SelectionMode::Multi, &committed);
        lookup.toggle("acct-04");
        lookup.toggle("acct-07");
        assert_eq!(lookup.selected_count(), 1);
        drop(lookup);
        assert_eq!(committed, vec!["acct-04".to_owned()]);
    }

    #[test]
    fn stale_responses_cannot_overwrite_newer_state() {
        let mut lookup = model(SelectionMode::Single, &[]);
        let session = session();
        let old = lookup.begin_load(session);
        let new = lookup.begin_load(session);
        assert_eq!(lookup.load, LoadState::Loading);
        assert!(!lookup.apply_failure(Some(session), &old, "old request failed"));
        assert_eq!(lookup.load, LoadState::Loading);
        assert_eq!(lookup.stale_ignored, 1);
        assert!(lookup.apply_success(Some(session), &new));
        assert_eq!(lookup.load, LoadState::Ready);
        assert_eq!(lookup.stale_ignored, 1);
    }

    #[test]
    fn failure_and_unauthorized_are_not_zero_results() {
        let mut lookup = model(SelectionMode::Single, &[]);
        let session = session();
        let token = lookup.begin_load(session);
        assert!(lookup.apply_failure(Some(session), &token, "Couldn’t load accounts."));
        assert!(matches!(lookup.load, LoadState::Failed(_)));
        assert!(!lookup.no_matches());
        assert_eq!(lookup.page().total, 24);

        let token = lookup.begin_load(session);
        assert!(lookup.apply_unauthorized(Some(session), &token));
        assert_eq!(lookup.load, LoadState::Unauthorized);
        assert!(!lookup.no_matches());
    }

    #[test]
    fn session_ids_are_never_reused() {
        let mut ids = SessionIds::default();
        let first = ids.issue();
        let second = ids.issue();
        let third = ids.issue();
        assert_ne!(first, second);
        assert_ne!(second, third);
        assert_ne!(first, third);
        assert_ne!(first.0, 0);
    }

    #[test]
    fn a_closed_dialog_cannot_deliver_into_a_new_open() {
        let mut ids = SessionIds::default();
        let closed = ids.issue();
        let active = ids.issue();
        let mut old_dialog = model(SelectionMode::Single, &[]);
        let old_token = old_dialog.begin_load(closed);
        let mut new_dialog = model(SelectionMode::Single, &[]);
        let new_token = new_dialog.begin_load(active);

        assert_eq!(old_token.generation, new_token.generation);

        assert!(!new_dialog.apply_success(Some(active), &old_token));
        assert_eq!(new_dialog.load, LoadState::Loading);
        assert_eq!(new_dialog.stale_ignored, 1);

        assert!(!old_dialog.apply_success(None, &old_token));
        assert_eq!(old_dialog.load, LoadState::Loading);

        assert!(new_dialog.apply_success(Some(active), &new_token));
        assert_eq!(new_dialog.load, LoadState::Ready);
    }

    #[test]
    fn query_sort_page_and_size_changes_invalidate_a_pending_response() {
        let session = session();
        let mut lookup = model(SelectionMode::Single, &[]);

        let token = lookup.begin_load(session);
        lookup.set_page(1);
        assert_eq!(lookup.page, 1);
        assert_eq!(lookup.load, LoadState::Ready);
        assert!(!lookup.apply_success(Some(session), &token));

        let token = lookup.begin_load(session);
        lookup.set_query("player 2");
        assert!(!lookup.apply_success(Some(session), &token));

        let token = lookup.begin_load(session);
        lookup.toggle_sort(1);
        assert!(!lookup.apply_success(Some(session), &token));

        let token = lookup.begin_load(session);
        lookup.set_page_size(25);
        assert!(!lookup.apply_success(Some(session), &token));
    }

    #[test]
    fn a_prior_choice_that_is_now_unavailable_is_rejected() {
        let columns = vec![Column::new("Window", 1.0)];
        let rows = vec![
            Row::new(
                "window-1",
                "Avery",
                vec!["Avery · available".into()],
                Availability::Available,
            ),
            Row::new(
                "window-2",
                "Casey",
                vec!["Casey · no game window".into()],
                Availability::Unavailable,
            )
            .unavailable(),
        ];
        let committed = vec!["window-2".to_owned()];
        let mut lookup = LookupModel::new(
            LookupKind::Windows,
            SelectionMode::Multi,
            FixtureSource::new(columns, rows),
            10,
            &committed,
        );
        let error = lookup.validate_selection().unwrap_err();
        assert!(error.contains("not available to choose"));
        assert!(lookup.invalid.is_some());
        assert_eq!(lookup.selected_ids(), committed);

        lookup.deselect("window-2");
        lookup.select("window-1");
        assert_eq!(
            lookup.validate_selection().unwrap(),
            vec!["window-1".to_owned()]
        );
    }

    #[test]
    fn pagination_stays_clear_for_more_than_one_hundred_rows() {
        let columns = vec![Column::new("Account", 1.0)];
        let rows = (1..=120)
            .map(|number| {
                let name = format!("Player {number:03}");
                Row::new(
                    format!("acct-{number:03}"),
                    name.clone(),
                    vec![name],
                    Availability::Available,
                )
            })
            .collect();
        let mut lookup = LookupModel::new(
            LookupKind::Accounts,
            SelectionMode::Single,
            FixtureSource::new(columns, rows),
            10,
            &[],
        );
        assert_eq!(lookup.page().pages, 12);
        lookup.last_page();
        assert_eq!(lookup.page, 11);
        assert_eq!(lookup.page().range_text(), "111–120 of 120");
        lookup.first_page();
        assert_eq!(lookup.page, 0);
        lookup.set_page_size(50);
        assert_eq!(lookup.page().pages, 3);
        lookup.set_page_size(17);
        assert_eq!(lookup.page_size, DEFAULT_PAGE_SIZE);
    }

    #[test]
    fn invalid_selection_is_rejected_with_actionable_copy() {
        let mut lookup = model(SelectionMode::Single, &[]);
        lookup.select("acct-removed");
        let error = lookup.validate_selection().unwrap_err();
        assert!(error.contains("no longer available"));
        assert!(lookup.invalid.is_some());
        lookup.select("acct-01");
        assert_eq!(lookup.validate_selection().unwrap(), vec!["acct-01"]);
        assert!(lookup.invalid.is_none());
    }

    #[test]
    fn selecting_an_empty_draft_is_rejected() {
        let mut lookup = model(SelectionMode::Multi, &[]);
        let error = lookup.validate_selection().unwrap_err();
        assert!(error.contains("Choose an account"));
    }

    #[test]
    fn unavailable_rows_can_be_read_but_are_not_selectable() {
        let columns = vec![Column::new("Account", 1.0), Column::new("Window", 1.0)];
        let rows = vec![
            Row::new(
                "window-1",
                "Avery",
                vec!["Avery".into(), "Available".into()],
                Availability::Available,
            ),
            Row::new(
                "window-2",
                "Casey",
                vec!["Casey".into(), "No game window".into()],
                Availability::Unavailable,
            )
            .unavailable(),
        ];
        let lookup = LookupModel::new(
            LookupKind::Windows,
            SelectionMode::Multi,
            FixtureSource::new(columns, rows),
            10,
            &[],
        );
        assert_eq!(lookup.page().total, 2);
        assert!(!lookup.source.rows[1].selectable);
    }

    #[test]
    fn page_size_options_are_the_reviewed_set() {
        assert_eq!(PAGE_SIZES, [10, 25, 50]);
        assert_eq!(normalize_page_size(0), 10);
        assert_eq!(normalize_page_size(24), 10);
        assert_eq!(normalize_page_size(25), 25);
        assert_eq!(normalize_page_size(50), 50);
    }

    #[test]
    fn shared_match_helper_agrees_with_source_filter() {
        let source = accounts();
        let needle = "fixture_player_2";
        assert!(matches_query(
            &source.rows[19].cells,
            &source.columns,
            needle
        ));
        assert!(!matches_query(
            &source.rows[0].cells,
            &source.columns,
            "zzz"
        ));
    }
}
