//! Window state and rules: modes, station lists, selection, catalog fetching and error text
//! (RadioAtlas.qml §3 of docs/spec/ui.md). Pure logic; the window performs the effects.

use crate::model::{self, Station};
use crate::state::State;

pub const WORLD_LIMIT: usize = 5000;
const EXPANSION_MISSES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    World,
    Favorites,
    Recent,
    Search,
    Country,
    Random,
    /// Most played stations right now (F7).
    Trending,
    /// Genre names to browse (rows are pseudo-stations, see `browse_station`).
    Tags,
    /// Language names to browse.
    Languages,
    /// YouTube Music track search results (F9 UI); rows mirror `tracks` as pseudo-stations.
    TrackSearch,
    /// Synced lyrics lines for the playing track (F10); rows are `lyr:<index>` pseudo-stations.
    Lyrics,
    /// Mix names derived from history (F12); rows are `mix:<index>` pseudo-stations.
    Mixes,
    /// Stations of one opened mix.
    MixList,
    /// Subscribed podcast feeds (F12); rows are `podfeed:<index>` pseudo-stations.
    Podcasts,
    /// Episodes of one opened feed; rows are `pod:` episode slots.
    PodcastEpisodes,
    /// Scanned local music folder; rows are `file:` slots.
    LocalFiles,
    /// Subsonic library search results (F12); rows are `subsonic:<id>` slots.
    SubsonicSearch,
    /// YouTube video search results; rows mirror `tracks` with `vid:` uuids (F13).
    VideoSearch,
    /// Favorites filtered to one slot kind (F13); rows live in `filtered`.
    RadioFavorites,
    TrackFavorites,
    VideoFavorites,
    /// Recent plays filtered to one slot kind (F13); rows live in `filtered`.
    RadioRecent,
    TrackRecent,
    VideoRecent,
    PodRecent,
    /// Podcast discovery (F13): show rows (`podshow:<browseId>`) or one show's episode tracks.
    PodcastSearch,
}

/// A browse row: `tag:<name>` / `lang:<name>` uuid, display name carries the station count.
pub fn browse_station(name: &str, count: u64, tag: bool) -> Station {
    Station {
        uuid: format!("{}:{name}", if tag { "tag" } else { "lang" }),
        name: format!("{name} · {count}"),
        tags: name.to_owned(),
        ..Default::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    World,
    Country(String),
    Search(String),
    /// Station ids to avoid.
    Random(Vec<String>),
    Top,
    Tags,
    Languages,
    ByTag(String),
    ByLanguage(String),
    TrackSearch(String),
    /// Next filtered-search page by continuation token (F13).
    TrackContinue(String),
    /// Podcast show discovery by query (F13).
    PodcastShows(String),
    SubsonicSearch(String),
}

impl Request {
    /// Same action and value (random exclusions are recomputed, so they don't count).
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Random(_), Self::Random(_)) => true,
            _ => self == other,
        }
    }
}

/// What the window must do after a state change.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Fetch(Request),
    /// Play `stations[index]` with that list as the queue.
    Play(Vec<Station>, usize),
    /// Play `tracks[index]` with those tracks as the VOD queue.
    PlayTracks(Vec<crate::yt::Track>, usize),
    /// Fetch one podcast feed by URL.
    FetchPodcast(String),
    /// Fetch one podcast show's episodes by browse id (F13 discovery).
    FetchPodcastShow(String),
    /// Play `episodes[index]` with those episodes as the podcast queue.
    PlayPodcasts(Vec<crate::podcasts::Episode>, usize),
    /// Play `songs[index]` with those songs as the Subsonic queue.
    PlaySubsonic(Vec<crate::subsonic::Song>, usize),
    /// Replace the search field's text.
    SearchText(String),
}

#[derive(Default)]
pub struct Atlas {
    pub world: Vec<Station>,
    results: Vec<Station>,
    pub favorites: Vec<Station>,
    pub recent: Vec<Station>,
    mode: Option<Mode>,
    pub search: String,
    active_country: String,
    active_country_name: String,
    browsed_country: String,
    country_cache_loaded: bool,
    selected: Option<usize>,
    pub keyboard_selection: bool,
    fetching: Option<Request>,
    queued: Option<Request>,
    random_pending: bool,
    last_random: String,
    pub fetch_error: String,
    pub local_error: String,
    /// The playing station, from the player status (empty uuid when nothing plays).
    playing: Option<Station>,
    expansion_misses: u32,
    /// Tracks behind the TrackSearch rows (same order); durations live here, not in Station.
    tracks: Vec<crate::yt::Track>,
    /// Synced lyric lines of the current track (F10), empty until a hit lands.
    lyrics_lines: Vec<crate::lyrics::LyricLine>,
    lyrics_key: Option<String>,
    /// History mixes (F12), recomputed by the window whenever a play lands.
    mixes: Vec<crate::model::Mix>,
    subs: Vec<crate::podcasts::FeedSub>,
    episodes: Vec<crate::podcasts::Episode>,
    songs: Vec<crate::subsonic::Song>,
    /// Favorites/recent filtered by slot kind behind the per-mode saved tabs (F13).
    filtered: Vec<Station>,
    /// Continuation token of the current filtered search, when another page exists (F13).
    search_cont: Option<String>,
    loading_more: bool,
}

impl Atlas {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mode(&self) -> Mode {
        self.mode.unwrap_or(Mode::World)
    }
    pub fn display(&self) -> &[Station] {
        match self.mode() {
            Mode::Favorites => &self.favorites,
            Mode::Recent => &self.recent,
            Mode::RadioFavorites
            | Mode::RadioRecent
            | Mode::TrackFavorites
            | Mode::VideoFavorites
            | Mode::TrackRecent
            | Mode::VideoRecent
            | Mode::PodRecent => &self.filtered,
            _ => &self.results,
        }
    }
    pub fn remote(&self) -> bool {
        !matches!(
            self.mode(),
            Mode::Favorites
                | Mode::Recent
                | Mode::RadioFavorites
                | Mode::RadioRecent
                | Mode::TrackFavorites
                | Mode::VideoFavorites
                | Mode::TrackRecent
                | Mode::VideoRecent
                | Mode::PodRecent
        )
    }
    pub fn fetching(&self) -> bool {
        self.fetching.is_some() || self.queued.is_some()
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn selected_station(&self) -> Option<&Station> {
        self.selected.and_then(|i| self.display().get(i))
    }
    pub fn active_country(&self) -> (&str, &str) {
        (&self.active_country, &self.active_country_name)
    }
    pub fn browsed_country(&self) -> &str {
        &self.browsed_country
    }
    fn playing_uuid(&self) -> &str {
        self.playing.as_ref().map_or("", |s| s.uuid.as_str())
    }

    /// Stations for the globe: the catalog plus the list on screen (RadioModel.mergeGeoStations).
    pub fn geo_stations(&self) -> Vec<Station> {
        crate::geo::merge_geo_stations(&self.world, self.display(), crate::geo::countries())
    }

    /// Map hint and empty-list text take this first (RadioAtlas.qml:1824-1844).
    pub fn error(&self) -> &str {
        if self.fetch_error.is_empty() {
            &self.local_error
        } else {
            &self.fetch_error
        }
    }

    pub fn empty_text(&self) -> String {
        if !self.error().is_empty() {
            return self.error().to_owned();
        }
        match self.mode() {
            Mode::Podcasts => {
                if self.subs.is_empty() {
                    "Nenhum feed — adicione com --podcasts add <url>.".into()
                } else {
                    "Nenhum podcast.".into()
                }
            }
            Mode::PodcastEpisodes => "Sem episódios neste feed.".into(),
            Mode::LocalFiles => "Sem arquivos — defina a pasta com --local-dir <caminho>.".into(),
            Mode::SubsonicSearch => {
                if self.search.trim().is_empty() {
                    "Busque na sua biblioteca Subsonic.".into()
                } else {
                    "Nada encontrado no servidor.".into()
                }
            }
            Mode::Mixes => {
                if self.mixes.is_empty() {
                    "Ouça algumas estações — os mixes nascem do histórico.".into()
                } else {
                    "Nenhum mix.".into()
                }
            }
            Mode::MixList => "Mix vazio.".into(),
            Mode::Lyrics => {
                if self.lyrics_key.is_none() {
                    "Toque uma estação ou faixa — a letra aparece aqui.".into()
                } else if self.lyrics_lines.is_empty() {
                    "Letra não encontrada para esta faixa.".into()
                } else {
                    "Sem letra em exibição.".into()
                }
            }
            Mode::TrackSearch => {
                if self.search.trim().is_empty() {
                    "Digite o nome da faixa e aperte Enter.".into()
                } else {
                    "Nenhuma faixa encontrada.".into()
                }
            }
            Mode::VideoSearch => {
                if self.search.trim().is_empty() {
                    "Digite o nome do video e aperte Enter.".into()
                } else {
                    "Nenhum video encontrado.".into()
                }
            }
            Mode::RadioFavorites => "Nenhuma rádio favoritada ainda. Selecione uma estação e aperte F.".into(),
            Mode::RadioRecent => "Nenhuma rádio ouvida ainda.".into(),
            Mode::TrackFavorites => "Nenhuma música favoritada ainda.".into(),
            Mode::VideoFavorites => "Nenhum vídeo favoritado ainda.".into(),
            Mode::TrackRecent => "Nenhuma música ouvida ainda.".into(),
            Mode::VideoRecent => "Nenhum vídeo assistido ainda.".into(),
            Mode::PodRecent => "Nenhum episódio ouvido ainda.".into(),
            Mode::PodcastSearch => {
                if self.search.trim().is_empty() {
                    "Digite o nome do podcast para descobrir.".into()
                } else {
                    "Nenhum podcast encontrado.".into()
                }
            }
            Mode::Trending => "Nenhuma estação em alta agora.".into(),
            Mode::Tags => "Sem gêneros no diretório.".into(),
            Mode::Languages => "Sem idiomas no diretório.".into(),
            Mode::Favorites => "Nenhum favorito ainda. Selecione uma estação e aperte F.".into(),
            Mode::Recent => "Nenhuma rádio ouvida ainda.".into(),
            Mode::Search => format!("Nenhuma estação encontrada para “{}”.", self.search.trim()),
            Mode::Country if !self.active_country_name.is_empty() => {
                format!("Nenhuma estação funcionando em {}.", self.active_country_name)
            }
            Mode::Country => "Nenhuma estação funcionando neste país.".into(),
            _ => "Nenhuma estação funcionando encontrada.".into(),
        }
    }

    // ---- selection ----

    pub fn set_selection(&mut self, index: Option<usize>, from_keyboard: bool) {
        let count = self.display().len();
        self.selected = index.filter(|_| count > 0).map(|i| i.min(count - 1));
        if from_keyboard {
            self.keyboard_selection = true;
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let count = self.display().len() as isize;
        if count == 0 {
            return;
        }
        let next = match self.selected {
            None if delta > 0 => 0,
            None => count - 1,
            Some(i) => (i as isize + delta).rem_euclid(count),
        };
        self.set_selection(Some(next as usize), true);
    }

    fn set_list(&mut self, mode: Mode, stations: Vec<Station>, preserve: bool) {
        let keep = preserve.then(|| (self.selected_station().map(|s| s.uuid.clone()), self.keyboard_selection));
        self.mode = Some(mode);
        // Leaving random drops a pending auto-play (RadioAtlas.qml:33-34).
        if mode != Mode::Random {
            self.random_pending = false;
        }
        match mode {
            Mode::Favorites => self.favorites = stations,
            Mode::Recent => self.recent = stations,
            _ => self.results = stations,
        }
        let (uuid, keyboard) = keep.unwrap_or_default();
        self.keyboard_selection = keyboard;
        let index = uuid.and_then(|u| model::index_by_uuid(self.display(), &u));
        self.selected = index.or((!self.display().is_empty()).then_some(0));
    }

    /// The queue for playing the selected row (RadioAtlas.qml playStation): remote lists are cut
    /// to 500 stations around it, saved lists play whole.
    pub fn play_selected(&self) -> Option<Effect> {
        // Browse rows have nothing to play; `activate_selected` turns them into a fetch.
        if matches!(self.mode(), Mode::Tags | Mode::Languages | Mode::Lyrics | Mode::Mixes | Mode::Podcasts) {
            return None;
        }
        let station = self.selected_station()?;
        let rows = self.display();
        if self.remote() {
            let window = model::station_window(rows, &station.uuid, Some(500));
            let index = model::index_by_uuid(&window, &station.uuid)?;
            Some(Effect::Play(window, index))
        } else {
            Some(Effect::Play(rows.to_vec(), self.selected?))
        }
    }

    // ---- modes ----

    fn restore_playing_country(&mut self) {
        let (code, name) =
            self.playing.as_ref().map(|s| (s.country_code.clone(), s.country.clone())).unwrap_or_default();
        self.active_country = code;
        self.active_country_name = name;
    }

    fn leave_search(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        if self.search.is_empty() {
            Vec::new()
        } else {
            self.search.clear();
            vec![Effect::SearchText(String::new())]
        }
    }

    pub fn show_world(&mut self, refresh: bool) -> Vec<Effect> {
        let mut effects = self.leave_search();
        self.local_error.clear();
        self.set_list(Mode::World, self.world.clone(), false);
        if refresh {
            effects.extend(self.start_fetch(Request::World));
        }
        effects
    }

    /// User activation of the selected row: browse rows fetch their stations, the rest plays.
    pub fn activate_selected(&mut self) -> Option<Effect> {
        if self.mode() == Mode::Lyrics {
            return None;
        }
        if self.mode() == Mode::Podcasts {
            let index = self.selected?;
            let url = self.subs.get(index)?.url.clone();
            return Some(Effect::FetchPodcast(url));
        }
        if self.mode() == Mode::PodcastEpisodes {
            let index = self.selected?;
            self.episodes.get(index)?;
            return Some(Effect::PlayPodcasts(self.episodes.clone(), index));
        }
        if self.mode() == Mode::Mixes {
            let index = self.selected?;
            if let Some(mix) = self.mixes.get(index) {
                let stations = mix.stations.clone();
                self.set_list(Mode::MixList, stations, true);
            }
            return None;
        }
        if self.mode() == Mode::SubsonicSearch {
            let index = self.selected?;
            self.songs.get(index)?;
            return Some(Effect::PlaySubsonic(self.songs.clone(), index));
        }
        if self.mode() == Mode::PodcastSearch {
            let station = self.selected_station()?;
            if let Some(browse_id) = station.uuid.strip_prefix("podshow:") {
                return Some(Effect::FetchPodcastShow(browse_id.to_owned()));
            }
            let index = self.selected?;
            self.tracks.get(index)?;
            return Some(Effect::PlayTracks(self.tracks.clone(), index));
        }
        if matches!(self.mode(), Mode::TrackSearch | Mode::VideoSearch) {
            let index = self.selected?;
            self.tracks.get(index)?;
            return Some(Effect::PlayTracks(self.tracks.clone(), index));
        }
        if matches!(self.mode(), Mode::Tags | Mode::Languages) {
            let uuid = self.selected_station()?.uuid.clone();
            let (tag, name) = uuid.split_once(':')?;
            self.search = name.to_owned();
            return self.start_fetch(if tag == "tag" {
                Request::ByTag(name.to_owned())
            } else {
                Request::ByLanguage(name.to_owned())
            });
        }
        self.play_selected()
    }

    pub fn show_trending(&mut self) -> Vec<Effect> {
        let mut effects = self.leave_search();
        self.set_list(Mode::Trending, Vec::new(), false);
        effects.extend(self.start_fetch(Request::Top));
        effects
    }

    pub fn show_tags(&mut self) -> Vec<Effect> {
        let mut effects = self.leave_search();
        self.set_list(Mode::Tags, Vec::new(), false);
        effects.extend(self.start_fetch(Request::Tags));
        effects
    }

    pub fn show_languages(&mut self) -> Vec<Effect> {
        let mut effects = self.leave_search();
        self.set_list(Mode::Languages, Vec::new(), false);
        effects.extend(self.start_fetch(Request::Languages));
        effects
    }

    pub fn show_saved(&mut self, mode: Mode) -> Vec<Effect> {
        debug_assert!(matches!(mode, Mode::Favorites | Mode::Recent));
        let effects = self.leave_search();
        self.local_error.clear();
        self.mode = Some(mode);
        self.random_pending = false;
        self.selected = (!self.display().is_empty()).then_some(0);
        effects
    }

    /// (source is recent?, slot kind) behind a kind-filtered saved mode (F13).
    fn saved_filter(mode: Mode) -> Option<(bool, u8)> {
        Some(match mode {
            Mode::RadioFavorites => (false, model::KIND_RADIO),
            Mode::RadioRecent => (true, model::KIND_RADIO),
            Mode::TrackFavorites => (false, model::KIND_TRACK),
            Mode::TrackRecent => (true, model::KIND_TRACK),
            Mode::VideoFavorites => (false, model::KIND_VIDEO),
            Mode::VideoRecent => (true, model::KIND_VIDEO),
            Mode::PodRecent => (true, model::KIND_PODCAST),
            _ => return None,
        })
    }

    /// Saved list of one slot kind (per-mode Favoritos/Recentes tabs, F13).
    pub fn show_saved_kind(&mut self, mode: Mode, kind: u8) -> Vec<Effect> {
        let recent = matches!(mode, Mode::RadioRecent | Mode::TrackRecent | Mode::VideoRecent | Mode::PodRecent);
        let effects = self.leave_search();
        self.local_error.clear();
        let source = if recent { self.recent.clone() } else { self.favorites.clone() };
        self.filtered = source.into_iter().filter(|s| model::slot_kind(&s.uuid) == kind).collect();
        self.mode = Some(mode);
        self.random_pending = false;
        self.selected = (!self.filtered.is_empty()).then_some(0);
        effects
    }

    /// Live filter of the catalog while typing; false when the text is blank.
    pub fn preview_search(&mut self, text: &str) -> (bool, Vec<Effect>) {
        let query = text.trim();
        if query.is_empty() {
            return (false, self.show_world(true));
        }
        self.search = text.to_owned();
        self.restore_playing_country();
        self.fetch_error.clear();
        let rows = model::search_stations(&self.world, query, Some(150));
        self.set_list(Mode::Search, rows, false);
        (true, Vec::new())
    }

    /// Remote search (after the 300 ms debounce, or Enter).
    pub fn search(&mut self, text: &str) -> Vec<Effect> {
        if self.mode() == Mode::SubsonicSearch {
            return self.search_subsonic(text);
        }
        if self.mode() == Mode::TrackSearch {
            return self.search_tracks(text);
        }
        if self.mode() == Mode::VideoSearch {
            return self.search_videos(text);
        }
        if matches!(self.mode(), Mode::TrackFavorites | Mode::TrackRecent) {
            return self.search_tracks(text);
        }
        if matches!(self.mode(), Mode::VideoFavorites | Mode::VideoRecent) {
            return self.search_videos(text);
        }
        if matches!(self.mode(), Mode::Podcasts | Mode::PodcastEpisodes | Mode::PodRecent | Mode::PodcastSearch) {
            return self.search_podcast_shows(text);
        }
        let (ok, mut effects) = self.preview_search(text);
        if ok {
            effects.extend(self.start_fetch(Request::Search(text.trim().to_owned())));
        }
        effects
    }

    /// YouTube Music track search for the current box text (runs on submit/debounce, no local preview).
    pub fn search_tracks(&mut self, text: &str) -> Vec<Effect> {
        let query = text.trim().to_owned();
        if query.is_empty() {
            return self.show_world(true);
        }
        self.search = text.to_owned();
        self.fetch_error.clear();
        if self.mode() != Mode::TrackSearch {
            self.set_list(Mode::TrackSearch, Vec::new(), false);
        }
        self.start_fetch(Request::TrackSearch(query)).into_iter().collect()
    }

    /// YouTube video search (same fetch as tracks; rows get `vid:` uuids on apply, F13).
    pub fn search_videos(&mut self, text: &str) -> Vec<Effect> {
        let query = text.trim().to_owned();
        if query.is_empty() {
            return self.show_video_search();
        }
        self.search = text.to_owned();
        self.fetch_error.clear();
        if self.mode() != Mode::VideoSearch {
            self.set_list(Mode::VideoSearch, Vec::new(), false);
        }
        self.start_fetch(Request::TrackSearch(query)).into_iter().collect()
    }

    /// Open the Vídeos tab: reuse the box text when there is one, otherwise an empty teach state.
    pub fn show_video_search(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        if self.search.trim().is_empty() {
            self.set_list(Mode::VideoSearch, Vec::new(), false);
            Vec::new()
        } else {
            let text = self.search.clone();
            self.search_videos(&text)
        }
    }

    /// Open the Músicas tab: reuse the box text when there is one, otherwise an empty teach state.
    pub fn show_track_search(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        if self.search.trim().is_empty() {
            self.set_list(Mode::TrackSearch, Vec::new(), false);
            Vec::new()
        } else {
            let text = self.search.clone();
            self.search_tracks(&text)
        }
    }

    /// Track-search completion (separate from fetch_done: the payload is a page, not stations).
    /// A `TrackContinue` page appends, deduped by video id ("shows everything, gradually", F13).
    pub fn apply_track_search(
        &mut self,
        request: Request,
        result: Result<crate::yt::SearchPage, String>,
    ) -> Vec<Effect> {
        self.fetching = None;
        self.loading_more = false;
        if let Some(queued) = self.queued.take() {
            if self.still_wanted(&queued) {
                return self.start_fetch(queued).into_iter().collect();
            }
            return Vec::new();
        }
        if !self.still_wanted(&request) {
            return Vec::new();
        }
        let mode = match self.mode() {
            Mode::VideoSearch => Mode::VideoSearch,
            Mode::PodcastSearch => Mode::PodcastSearch,
            _ => Mode::TrackSearch,
        };
        let append = matches!(request, Request::TrackContinue(_));
        match result {
            Ok(page) => {
                self.search_cont = page.continuation;
                if append {
                    for track in page.tracks {
                        if !self.tracks.iter().any(|t| t.video_id == track.video_id) {
                            self.tracks.push(track);
                        }
                    }
                } else {
                    self.tracks = page.tracks.clone();
                }
                if mode == Mode::VideoSearch {
                    for track in &mut self.tracks {
                        track.kind = model::KIND_VIDEO;
                    }
                }
                let rows: Vec<Station> = self.tracks.iter().map(crate::yt::Track::to_station).collect();
                self.set_list(mode, rows, true);
            }
            Err(e) => {
                self.fetch_error = e;
                self.search_cont = None;
                if !append {
                    self.tracks.clear();
                    self.set_list(mode, Vec::new(), false);
                }
            }
        }
        Vec::new()
    }

    /// Whether the current filtered search has another page (F13).
    pub fn has_more(&self) -> bool {
        self.search_cont.is_some()
    }

    /// Fetch the next search page when the list nears its end (F13).
    pub fn load_more(&mut self) -> Vec<Effect> {
        if self.loading_more || self.fetching.is_some() {
            return Vec::new();
        }
        let Some(token) = self.search_cont.clone() else { return Vec::new() };
        self.loading_more = true;
        self.start_fetch(Request::TrackContinue(token)).into_iter().collect()
    }

    /// Open the podcast discovery tab: reuse the box text when there is one (F13).
    pub fn show_podcast_search(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        if self.search.trim().is_empty() {
            self.search_cont = None;
            self.set_list(Mode::PodcastSearch, Vec::new(), false);
            Vec::new()
        } else {
            let text = self.search.clone();
            self.search_podcast_shows(&text)
        }
    }

    fn search_podcast_shows(&mut self, text: &str) -> Vec<Effect> {
        let query = text.trim().to_owned();
        if query.is_empty() {
            return self.show_podcast_search();
        }
        self.search = text.to_owned();
        self.fetch_error.clear();
        self.search_cont = None;
        if self.mode() != Mode::PodcastSearch {
            self.set_list(Mode::PodcastSearch, Vec::new(), false);
        }
        self.start_fetch(Request::PodcastShows(query)).into_iter().collect()
    }

    /// Show-search completion: rows are `podshow:<browseId>` pseudo-stations (F13).
    pub fn apply_podcast_shows(&mut self, result: Result<Vec<crate::yt::PodcastShowRef>, String>) -> Vec<Effect> {
        self.fetching = None;
        if let Some(queued) = self.queued.take() {
            if self.still_wanted(&queued) {
                return self.start_fetch(queued).into_iter().collect();
            }
            return Vec::new();
        }
        if self.mode() != Mode::PodcastSearch {
            return Vec::new();
        }
        match result {
            Ok(shows) => {
                let rows = shows
                    .iter()
                    .map(|show| Station {
                        uuid: format!("podshow:{}", show.browse_id),
                        name: show.title.clone(),
                        url: show.browse_id.clone(),
                        favicon: show.thumb.clone(),
                        tags: show.author.clone(),
                        ..Default::default()
                    })
                    .collect();
                self.set_list(Mode::PodcastSearch, rows, false);
            }
            Err(e) => {
                self.fetch_error = e;
                self.set_list(Mode::PodcastSearch, Vec::new(), false);
            }
        }
        Vec::new()
    }

    /// One show's episodes as tracks in the discovery list (F13).
    pub fn apply_podcast_show_episodes(&mut self, result: Result<Vec<crate::yt::Track>, String>) {
        if self.mode() != Mode::PodcastSearch {
            return;
        }
        match result {
            Ok(tracks) => {
                self.tracks = tracks;
                let rows = self.tracks.iter().map(crate::yt::Track::to_station).collect();
                self.set_list(Mode::PodcastSearch, rows, true);
            }
            Err(e) => {
                self.fetch_error = e;
                self.set_list(Mode::PodcastSearch, Vec::new(), false);
            }
        }
    }

    /// Open the lyrics surface for whatever is playing (lines arrive via `apply_lyrics`).
    pub fn show_lyrics(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        let rows = self.lyric_rows();
        self.set_list(Mode::Lyrics, rows, false);
        Vec::new()
    }

    fn lyric_rows(&self) -> Vec<Station> {
        self.lyrics_lines
            .iter()
            .enumerate()
            .map(|(i, line)| Station { uuid: format!("lyr:{i}"), name: line.text.clone(), ..Default::default() })
            .collect()
    }

    /// Lyrics fetch completion: store lines; re-render only when the surface is showing.
    pub fn apply_lyrics(&mut self, key: String, hit: Option<crate::lyrics::LyricsHit>) {
        self.lyrics_key = Some(key);
        self.lyrics_lines = hit.map(|h| h.lines).unwrap_or_default();
        if self.mode() == Mode::Lyrics {
            let rows = self.lyric_rows();
            self.set_list(Mode::Lyrics, rows, false);
        }
    }

    /// Highlight the line sounding at `position_ms`; true when the selection moved.
    pub fn follow_lyrics(&mut self, position_ms: u64) -> bool {
        if self.mode() != Mode::Lyrics {
            return false;
        }
        let Some(index) = crate::lyrics::line_at(&self.lyrics_lines, position_ms) else { return false };
        if self.selected == Some(index) {
            return false;
        }
        self.set_selection(Some(index), true);
        true
    }

    /// Open the mixes surface (mix contents arrive via `apply_mixes`).
    pub fn show_mixes(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        let rows = self.mix_rows();
        self.set_list(Mode::Mixes, rows, false);
        Vec::new()
    }

    fn mix_rows(&self) -> Vec<Station> {
        self.mixes
            .iter()
            .enumerate()
            .map(|(i, mix)| Station {
                uuid: format!("mix:{i}"),
                name: format!("{} · {}", mix.name, mix.stations.len()),
                ..Default::default()
            })
            .collect()
    }

    /// Fresh mixes from the window (startup + every recorded play).
    pub fn apply_mixes(&mut self, mixes: Vec<crate::model::Mix>) {
        self.mixes = mixes;
        if self.mode() == Mode::Mixes {
            let rows = self.mix_rows();
            self.set_list(Mode::Mixes, rows, false);
        }
    }

    /// Open the subscriptions surface (feed contents arrive via `apply_podcast_feed`).
    pub fn show_podcasts(&mut self, subs: Vec<crate::podcasts::FeedSub>) -> Vec<Effect> {
        self.subs = subs;
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        let rows = self
            .subs
            .iter()
            .enumerate()
            .map(|(i, feed)| Station {
                uuid: format!("podfeed:{i}"),
                name: feed.title.clone(),
                url: feed.url.clone(),
                ..Default::default()
            })
            .collect();
        self.set_list(Mode::Podcasts, rows, false);
        Vec::new()
    }

    /// Open the Episódios tab over the last fetched feed (F13).
    pub fn show_episodes(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        let rows = self.episodes.iter().map(crate::podcasts::Episode::to_station).collect();
        self.set_list(Mode::PodcastEpisodes, rows, false);
        Vec::new()
    }

    /// Feed fetch completion: store episodes and open the list when still on Podcasts.
    pub fn apply_podcast_feed(&mut self, episodes: Vec<crate::podcasts::Episode>) {
        self.episodes = episodes;
        if self.mode() == Mode::Podcasts {
            let rows = self.episodes.iter().map(crate::podcasts::Episode::to_station).collect();
            self.set_list(Mode::PodcastEpisodes, rows, false);
        }
    }

    pub fn apply_podcast_error(&mut self, message: String) {
        self.fetch_error = message;
        if self.mode() == Mode::Podcasts {
            self.set_list(Mode::PodcastEpisodes, Vec::new(), false);
        }
    }

    /// Open the local-files surface (scan results arrive via `apply_local_files`).
    pub fn show_local_files(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        self.set_list(Mode::LocalFiles, Vec::new(), false);
        Vec::new()
    }

    pub fn apply_local_files(&mut self, stations: Vec<Station>) {
        if self.mode() == Mode::LocalFiles {
            self.set_list(Mode::LocalFiles, stations, false);
        }
    }

    /// Open the Subsonic search surface (results arrive via `apply_subsonic_results`).
    pub fn show_subsonic(&mut self) -> Vec<Effect> {
        self.queued = None;
        self.restore_playing_country();
        self.fetch_error.clear();
        if self.mode() != Mode::SubsonicSearch {
            self.set_list(Mode::SubsonicSearch, Vec::new(), false);
        }
        Vec::new()
    }

    pub fn search_subsonic(&mut self, text: &str) -> Vec<Effect> {
        let query = text.trim().to_owned();
        if query.is_empty() {
            return self.show_subsonic();
        }
        self.search = text.to_owned();
        self.fetch_error.clear();
        if self.mode() != Mode::SubsonicSearch {
            self.set_list(Mode::SubsonicSearch, Vec::new(), false);
        }
        self.start_fetch(Request::SubsonicSearch(query)).into_iter().collect()
    }

    pub fn apply_subsonic_results(
        &mut self,
        request: Request,
        result: Result<Vec<crate::subsonic::Song>, String>,
    ) -> Vec<Effect> {
        self.fetching = None;
        if let Some(queued) = self.queued.take() {
            if self.still_wanted(&queued) {
                return self.start_fetch(queued).into_iter().collect();
            }
            return Vec::new();
        }
        if !self.still_wanted(&request) {
            return Vec::new();
        }
        match result {
            Ok(songs) => {
                self.songs = songs.clone();
                let rows = songs.iter().map(crate::subsonic::Song::to_station).collect();
                self.set_list(Mode::SubsonicSearch, rows, false);
            }
            Err(e) => {
                self.fetch_error = e;
                self.set_list(Mode::SubsonicSearch, Vec::new(), false);
            }
        }
        Vec::new()
    }

    pub fn browse_country(&mut self, code: &str, name: &str) -> Vec<Effect> {
        let code = code.to_ascii_uppercase();
        if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
            return Vec::new();
        }
        let name = if name.is_empty() {
            crate::geo::countries().iter().find(|c| c.code == code).map(|c| c.name.clone()).unwrap_or_default()
        } else {
            name.to_owned()
        };
        self.queued = None;
        if self.mode() != Mode::Country || self.browsed_country != code {
            self.country_cache_loaded = false;
        }
        self.browsed_country = code.clone();
        let cached = model::stations_for_country(&self.world, &code, Some(500));
        self.world = model::prioritize_stations(&cached, &self.world, Some(WORLD_LIMIT));
        self.set_list(Mode::Country, cached, false);
        self.active_country = code.clone();
        self.active_country_name = name.clone();
        self.fetch_error.clear();
        self.search = name.clone();
        let mut effects = vec![Effect::SearchText(name)];
        effects.extend(self.start_fetch(Request::Country(code)));
        effects
    }

    /// A per-country cache file (re)written in the background (RadioAtlas.qml applyCountryCache).
    pub fn apply_country_cache(&mut self, code: &str, rows: Vec<Station>) {
        if self.mode() != Mode::Country || self.browsed_country != code || rows.len() > 25 {
            return;
        }
        if rows.iter().any(|s| s.country_code != code) {
            return;
        }
        self.country_cache_loaded = true;
        self.apply_country_stations(code, &rows);
    }

    fn apply_country_stations(&mut self, code: &str, rows: &[Station]) {
        if self.mode() != Mode::Country || self.browsed_country != code {
            return;
        }
        let merged = model::merge_stations(&self.results, rows, Some(500));
        self.world = model::prioritize_stations(rows, &self.world, Some(WORLD_LIMIT));
        self.set_list(Mode::Country, merged, true);
    }

    pub fn tune_random(&mut self) -> Vec<Effect> {
        let mut effects = self.leave_search();
        self.set_list(Mode::Random, Vec::new(), false);
        effects.extend(self.start_fetch(Request::Random(self.random_exclusions())));
        effects
    }

    /// Playing, last random and recent ids, up to 32 (RadioAtlas.qml randomExclusions).
    pub fn random_exclusions(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let candidates = [self.playing_uuid(), self.last_random.as_str()]
            .into_iter()
            .chain(self.recent.iter().map(|s| s.uuid.as_str()));
        for uuid in candidates {
            if out.len() >= 32 {
                break;
            }
            let valid = (20..=64).contains(&uuid.len()) && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            if valid && !out.iter().any(|u| u == uuid) {
                out.push(uuid.to_owned());
            }
        }
        out
    }

    // ---- fetching ----

    /// Returns the request to run now, or nothing when one is already running (the latest is
    /// queued instead, RadioAtlas.qml startFetch).
    fn start_fetch(&mut self, request: Request) -> Option<Effect> {
        if matches!(request, Request::Random(_)) {
            self.random_pending = true;
        }
        if let Some(running) = &self.fetching {
            if running.same(&request) {
                self.queued = None;
            } else if !self.queued.as_ref().is_some_and(|q| q.same(&request)) {
                self.queued = Some(request);
            }
            return None;
        }
        self.fetch_error.clear();
        self.fetching = Some(request.clone());
        Some(Effect::Fetch(request))
    }

    fn still_wanted(&self, request: &Request) -> bool {
        match request {
            // Browse fetches run from the Tags/Languages list but land in Search mode.
            Request::ByTag(name) | Request::ByLanguage(name) => self.search.trim() == name,
            Request::World => self.mode() == Mode::World,
            Request::Top => self.mode() == Mode::Trending,
            Request::Tags => self.mode() == Mode::Tags,
            Request::Languages => self.mode() == Mode::Languages,
            Request::Random(_) => self.mode() == Mode::Random && self.random_pending,
            Request::Search(text) => self.mode() == Mode::Search && self.search.trim() == text,
            Request::TrackSearch(text) => {
                matches!(self.mode(), Mode::TrackSearch | Mode::VideoSearch) && self.search.trim() == text
            }
            Request::TrackContinue(token) => {
                matches!(self.mode(), Mode::TrackSearch | Mode::VideoSearch)
                    && self.search_cont.as_deref() == Some(token.as_str())
            }
            Request::PodcastShows(text) => self.mode() == Mode::PodcastSearch && self.search.trim() == text,
            Request::SubsonicSearch(text) => self.mode() == Mode::SubsonicSearch && self.search.trim() == text,
            Request::Country(code) => self.mode() == Mode::Country && &self.browsed_country == code,
        }
    }

    /// A fetch ended. `result` is the station list or an error.
    pub fn fetch_done(&mut self, request: Request, result: Result<Vec<Station>, String>) -> Vec<Effect> {
        self.fetching = None;
        if let (Request::World, Ok(rows)) = (&request, &result) {
            self.world = model::merge_stations(&self.world, rows, Some(WORLD_LIMIT));
        }
        if let Some(queued) = self.queued.take() {
            if !self.still_wanted(&queued) {
                return Vec::new();
            }
            let queued = match queued {
                Request::Random(_) => Request::Random(self.random_exclusions()),
                other => other,
            };
            return self.start_fetch(queued).into_iter().collect();
        }
        let play_random = matches!(request, Request::Random(_)) && self.random_pending;
        if matches!(request, Request::Random(_)) {
            self.random_pending = false;
        }
        if !self.still_wanted_done(&request) {
            return Vec::new();
        }
        let rows = match result {
            Ok(rows) => rows,
            Err(_) => {
                self.fetch_error = if self.display().is_empty() {
                    "Radio Browser indisponível. Tente de novo em instantes.".into()
                } else {
                    "Radio Browser indisponível · mostrando estações em cache".into()
                };
                return Vec::new();
            }
        };
        match request {
            Request::World => self.set_list(Mode::World, self.world.clone(), true),
            Request::Country(code) => {
                if !self.country_cache_loaded {
                    self.apply_country_stations(&code, &rows);
                }
            }
            Request::Search(_) | Request::ByTag(_) | Request::ByLanguage(_) => self.set_list(Mode::Search, rows, true),
            Request::TrackSearch(_) => self.set_list(Mode::TrackSearch, rows, true),
            // Intercepted before Done::Fetch; kept for exhaustiveness.
            Request::TrackContinue(_) | Request::PodcastShows(_) => {}
            Request::SubsonicSearch(_) => self.set_list(Mode::SubsonicSearch, rows, true),
            Request::Top => self.set_list(Mode::Trending, rows, true),
            Request::Tags => self.set_list(Mode::Tags, rows, true),
            Request::Languages => self.set_list(Mode::Languages, rows, true),
            Request::Random(_) => {
                self.set_list(Mode::Random, rows, false);
                if play_random {
                    if let Some(first) = self.display().first() {
                        self.last_random = first.uuid.clone();
                        return self.play_selected().into_iter().collect();
                    }
                }
            }
        }
        Vec::new()
    }

    /// Completion check: random no longer needs to be pending (it was just consumed).
    fn still_wanted_done(&self, request: &Request) -> bool {
        match request {
            Request::Random(_) => self.mode() == Mode::Random,
            other => self.still_wanted(other),
        }
    }

    /// Whether another background catalog page may be fetched (RadioAtlas.qml:362-367).
    pub fn can_expand(&self) -> bool {
        !self.world.is_empty() && self.world.len() < WORLD_LIMIT && self.expansion_misses < EXPANSION_MISSES
    }

    pub fn reset_expansion(&mut self) {
        self.expansion_misses = 0;
    }

    /// A background page ended; returns the delay before the next one, if any.
    pub fn expansion_done(&mut self, result: Result<Vec<Station>, String>) -> Option<u32> {
        self.expansion_misses += 1;
        let delay = match result {
            Ok(rows) if !rows.is_empty() => {
                let before = self.world.len();
                self.world = model::merge_stations(&self.world, &rows, Some(WORLD_LIMIT));
                if self.world.len() > before {
                    self.expansion_misses = 0;
                    if self.mode() == Mode::World {
                        self.set_list(Mode::World, self.world.clone(), true);
                    }
                    1600
                } else {
                    10_000
                }
            }
            _ => 30_000,
        };
        self.can_expand().then_some(delay)
    }

    // ---- player and saved state ----

    /// The player status changed. Returns true when a new station started (the caller focuses
    /// the globe on it).
    pub fn set_playing(&mut self, station: Option<Station>) -> bool {
        let previous = self.playing_uuid().to_owned();
        self.playing = station.filter(|s| !s.uuid.is_empty());
        let uuid = self.playing_uuid().to_owned();
        let changed = !uuid.is_empty() && uuid != previous;
        if changed {
            if let Some(index) = model::index_by_uuid(self.display(), &uuid) {
                self.selected = Some(index);
            }
            self.restore_playing_country();
        }
        changed
    }

    /// A signal clicked on the globe: play it from the list on screen, or from the world list
    /// when it is only in the catalog (RadioAtlas.qml activateMapStation).
    pub fn activate_map_station(&mut self, uuid: &str) -> Vec<Effect> {
        let mut effects = Vec::new();
        let index = match model::index_by_uuid(self.display(), uuid) {
            Some(index) => index,
            None => {
                let Some(index) = model::index_by_uuid(&self.world, uuid) else { return effects };
                effects = self.show_world(false);
                index
            }
        };
        self.set_selection(Some(index), false);
        effects.extend(self.play_selected());
        effects
    }

    pub fn stop_requested(&mut self) {
        self.random_pending = false;
    }

    /// Saved favorites/history (re)loaded (RadioAtlas.qml applyLocalState).
    pub fn apply_state(&mut self, state: State) {
        let keep = self.selected_station().map(|s| s.uuid.clone());
        self.favorites = state.favorites;
        self.recent = state.recent;
        // Kind-filtered saved lists are snapshots: rebuild so toggles/plays show at once (F13).
        if let Some((recent, kind)) = Self::saved_filter(self.mode()) {
            let source = if recent { self.recent.clone() } else { self.favorites.clone() };
            self.filtered = source.into_iter().filter(|s| model::slot_kind(&s.uuid) == kind).collect();
        }
        if !self.remote() {
            let index = keep
                .and_then(|u| model::index_by_uuid(self.display(), &u))
                .or_else(|| model::index_by_uuid(self.display(), self.playing_uuid()));
            let count = self.display().len();
            self.selected = index.or(self.selected.filter(|_| count > 0).map(|i| i.min(count - 1)));
        }
    }

    pub fn is_favorite(&self, uuid: &str) -> bool {
        !uuid.is_empty() && self.favorites.iter().any(|s| s.uuid == uuid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(uuid: &str, code: &str) -> Station {
        Station {
            uuid: uuid.into(),
            name: format!("Radio {uuid}"),
            country_code: code.into(),
            country: code.into(),
            ..Default::default()
        }
    }

    fn uuid(n: usize) -> String {
        format!("{n:08x}-0000-0000-0000-000000000000")
    }

    #[test]
    fn a_busy_fetch_queues_only_the_latest_request_and_revalidates_it() {
        let mut atlas = Atlas::new();
        assert_eq!(atlas.show_world(true), vec![Effect::Fetch(Request::World)]);
        // Typing while the world loads: only the last search waits.
        assert!(atlas.search("ja").is_empty());
        assert!(atlas.search("jazz").is_empty());
        assert!(atlas.fetching());
        let effects = atlas.fetch_done(Request::World, Ok(vec![station("a", "US")]));
        assert_eq!(effects, vec![Effect::Fetch(Request::Search("jazz".into()))]);
        assert_eq!(atlas.world.len(), 1, "world rows merge even when the queue wins");
        // A queued search the user abandoned is dropped.
        atlas.search("rock");
        atlas.show_saved(Mode::Favorites);
        assert!(atlas.fetch_done(Request::Search("jazz".into()), Ok(vec![])).is_empty());
        assert!(!atlas.fetching());
        assert_eq!(atlas.mode(), Mode::Favorites);
    }

    #[test]
    fn repeating_the_running_request_cancels_the_queue() {
        let mut atlas = Atlas::new();
        atlas.show_world(true);
        atlas.search("jazz");
        atlas.show_world(true);
        assert!(atlas.fetch_done(Request::World, Ok(vec![])).is_empty());
        assert!(!atlas.fetching());
    }

    #[test]
    fn failures_keep_cached_rows_and_say_so() {
        let mut atlas = Atlas::new();
        atlas.world = vec![station("a", "US")];
        atlas.show_world(true);
        atlas.fetch_done(Request::World, Err("down".into()));
        assert_eq!(atlas.error(), "Radio Browser indisponível · mostrando estações em cache");
        assert_eq!(atlas.display().len(), 1);
        atlas.search("zzz");
        atlas.fetch_done(Request::Search("zzz".into()), Err("down".into()));
        assert_eq!(atlas.empty_text(), "Radio Browser indisponível. Tente de novo em instantes.");
    }

    #[test]
    fn random_plays_its_first_row_unless_stopped_meanwhile() {
        let mut atlas = Atlas::new();
        let effects = atlas.tune_random();
        assert!(matches!(&effects[..], [Effect::Fetch(Request::Random(_))]));
        let rows = vec![station(&uuid(1), "BR"), station(&uuid(2), "AR")];
        let effects = atlas.fetch_done(Request::Random(vec![]), Ok(rows.clone()));
        match &effects[..] {
            [Effect::Play(queue, index)] => assert_eq!(queue[*index].uuid, uuid(1)),
            other => panic!("{other:?}"),
        }
        assert!(atlas.random_exclusions().contains(&uuid(1)));
        atlas.tune_random();
        atlas.stop_requested();
        assert!(atlas.fetch_done(Request::Random(vec![]), Ok(rows)).is_empty());
        assert_eq!(atlas.display().len(), 2, "the list still shows");
    }

    #[test]
    fn country_browse_shows_cached_rows_then_merges_the_fetch() {
        let mut atlas = Atlas::new();
        atlas.world = vec![station("a", "US"), station("b", "BR")];
        let effects = atlas.browse_country("br", "");
        assert_eq!(effects[0], Effect::SearchText("Brazil".into()));
        assert_eq!(effects[1], Effect::Fetch(Request::Country("BR".into())));
        assert_eq!(atlas.display().len(), 1);
        assert_eq!(atlas.world[0].uuid, "b", "browsed country first in the catalog");
        atlas.fetch_done(Request::Country("BR".into()), Ok(vec![station("c", "BR")]));
        assert_eq!(atlas.display().iter().map(|s| s.uuid.as_str()).collect::<Vec<_>>(), ["b", "c"]);
        // A cache for another country, or with foreign rows, is ignored.
        atlas.apply_country_cache("BR", vec![station("d", "US")]);
        atlas.apply_country_cache("AR", vec![station("e", "AR")]);
        assert_eq!(atlas.display().len(), 2);
        assert_eq!(atlas.empty_text(), "Nenhuma estação funcionando em Brazil.");
    }

    #[test]
    fn selection_wraps_and_survives_list_updates() {
        let mut atlas = Atlas::new();
        atlas.world = vec![station("a", "US"), station("b", "US"), station("c", "US")];
        atlas.show_world(false);
        assert_eq!(atlas.selected(), Some(0));
        atlas.move_selection(-1);
        assert_eq!(atlas.selected(), Some(2));
        assert!(atlas.keyboard_selection);
        // New catalog rows keep the selected station selected.
        atlas.show_world(true);
        atlas.move_selection(1);
        atlas.fetch_done(Request::World, Ok(vec![station("z", "US")]));
        assert_eq!(atlas.selected_station().map(|s| s.uuid.as_str()), Some("b"));
    }

    #[test]
    fn subsonic_search_plays_songs() {
        let mut atlas = Atlas::new();
        atlas.show_subsonic();
        assert_eq!(atlas.mode(), Mode::SubsonicSearch);
        let effects = atlas.search("a-ha");
        assert_eq!(effects, vec![Effect::Fetch(Request::SubsonicSearch("a-ha".into()))]);
        let song = crate::subsonic::Song {
            id: "s1".into(),
            title: "Song".into(),
            artist: "Singer".into(),
            duration_secs: Some(213),
            suffix: "flac".into(),
        };
        atlas.apply_subsonic_results(Request::SubsonicSearch("a-ha".into()), Ok(vec![song]));
        assert_eq!(atlas.display()[0].url, "subsonic:s1");
        match atlas.activate_selected() {
            Some(Effect::PlaySubsonic(songs, index)) => {
                assert_eq!(index, 0);
                assert_eq!(songs[0].duration_secs, Some(213));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn local_files_surface_plays_file_slots() {
        let mut atlas = Atlas::new();
        atlas.show_local_files();
        assert_eq!(atlas.mode(), Mode::LocalFiles);
        assert!(atlas.empty_text().contains("--local-dir"));
        atlas.apply_local_files(vec![Station {
            uuid: "C:/music/a.mp3".into(),
            name: "a".into(),
            url: "file:C:/music/a.mp3".into(),
            ..Default::default()
        }]);
        assert_eq!(atlas.display().len(), 1);
        match atlas.activate_selected() {
            Some(Effect::Play(stations, index)) => {
                assert_eq!(index, 0);
                assert_eq!(stations[0].url, "file:C:/music/a.mp3");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn podcasts_surface_opens_feed_and_plays_episode() {
        let mut atlas = Atlas::new();
        atlas.show_podcasts(vec![crate::podcasts::FeedSub {
            url: "https://ex.example/feed.xml".into(),
            title: "Cast".into(),
        }]);
        assert_eq!(atlas.mode(), Mode::Podcasts);
        assert_eq!(atlas.display()[0].name, "Cast");
        match atlas.activate_selected() {
            Some(Effect::FetchPodcast(url)) => assert_eq!(url, "https://ex.example/feed.xml"),
            other => panic!("{other:?}"),
        }
        let episode = crate::podcasts::Episode {
            title: "Ep 1".into(),
            url: "https://cdn.example/ep1.mp3".into(),
            duration_secs: Some(754),
            published: String::new(),
            feed_title: "Cast".into(),
        };
        atlas.apply_podcast_feed(vec![episode]);
        assert_eq!(atlas.mode(), Mode::PodcastEpisodes);
        assert_eq!(atlas.display()[0].url, "pod:https://cdn.example/ep1.mp3");
        match atlas.activate_selected() {
            Some(Effect::PlayPodcasts(episodes, index)) => {
                assert_eq!(index, 0);
                assert_eq!(episodes[0].duration_secs, Some(754));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn mixes_surface_opens_and_plays() {
        let mut atlas = Atlas::new();
        atlas.apply_mixes(vec![crate::model::Mix {
            name: "Mais tocadas".into(),
            stations: vec![
                Station { uuid: "a".into(), name: "A".into(), ..Default::default() },
                Station { uuid: "b".into(), name: "B".into(), ..Default::default() },
            ],
        }]);
        atlas.show_mixes();
        assert_eq!(atlas.mode(), Mode::Mixes);
        assert_eq!(atlas.display()[0].name, "Mais tocadas · 2");
        assert!(atlas.activate_selected().is_none());
        // Opening the mix lands on its stations; activating plays the selected one.
        assert_eq!(atlas.mode(), Mode::MixList);
        assert_eq!(atlas.display().len(), 2);
        match atlas.activate_selected() {
            Some(Effect::Play(stations, index)) => {
                assert_eq!(index, 0);
                assert_eq!(stations[1].uuid, "b");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lyrics_surface_shows_and_follows_lines() {
        let mut atlas = Atlas::new();
        atlas.show_lyrics();
        assert_eq!(atlas.mode(), Mode::Lyrics);
        assert!(atlas.display().is_empty());
        assert!(atlas.empty_text().contains("Toque uma estação"));
        let hit = crate::lyrics::LyricsHit {
            source: "LRCLIB".into(),
            lines: vec![
                crate::lyrics::LyricLine { time_ms: 0, text: "line one".into() },
                crate::lyrics::LyricLine { time_ms: 10_000, text: "line two".into() },
                crate::lyrics::LyricLine { time_ms: 20_000, text: "line three".into() },
            ],
        };
        atlas.apply_lyrics("a|t".into(), Some(hit));
        assert_eq!(atlas.display().len(), 3);
        assert_eq!(atlas.display()[1].uuid, "lyr:1");
        assert!(!atlas.follow_lyrics(5_000));
        assert!(atlas.follow_lyrics(11_000));
        assert_eq!(atlas.selected_station().unwrap().name, "line two");
        assert!(!atlas.follow_lyrics(12_000));
        assert!(atlas.activate_selected().is_none());
    }

    #[test]
    fn track_search_flow_plays_tracks_with_durations() {
        let mut atlas = Atlas::new();
        atlas.show_track_search();
        assert_eq!(atlas.mode(), Mode::TrackSearch);
        assert!(atlas.display().is_empty());
        let effects = atlas.search("a-ha");
        assert_eq!(effects, vec![Effect::Fetch(Request::TrackSearch("a-ha".into()))]);
        let track = |id: &str, title: &str, secs: u64| crate::yt::Track {
            video_id: id.to_owned(),
            title: title.to_owned(),
            artist: "Artist".into(),
            duration_secs: Some(secs),
            thumb: String::new(),
            kind: model::KIND_TRACK,
        };
        let tracks = vec![track("AAAAAAAAAAA", "One", 61), track("BBBBBBBBBBB", "Two", 62)];
        atlas.apply_track_search(
            Request::TrackSearch("a-ha".into()),
            Ok(crate::yt::SearchPage { tracks, continuation: None }),
        );
        assert_eq!(atlas.display().len(), 2);
        assert_eq!(atlas.display()[1].url, "BBBBBBBBBBB");
        atlas.set_selection(Some(1), false);
        match atlas.activate_selected() {
            Some(Effect::PlayTracks(queue, index)) => {
                assert_eq!(index, 1);
                assert_eq!(queue[1].duration_secs, Some(62));
            }
            other => panic!("{other:?}"),
        }
        // A late answer for a superseded query is ignored.
        atlas.apply_track_search(
            Request::TrackSearch("other".into()),
            Ok(crate::yt::SearchPage { tracks: vec![], continuation: None }),
        );
        assert_eq!(atlas.display().len(), 2);
    }

    #[test]
    fn saved_kind_lists_rebuild_on_apply_state() {
        let mut atlas = Atlas::new();
        atlas.show_saved_kind(Mode::RadioFavorites, model::KIND_RADIO);
        assert!(atlas.display().is_empty());
        atlas.apply_state(State {
            favorites: vec![station("r1", "US"), Station { uuid: "dQw4w9WgXcQ".into(), ..Default::default() }],
            recent: vec![],
            volume: 70,
            output: String::new(),
            allow_fake_ip: false,
            reconnect: false,
            recording: false,
            listenbrainz_token: String::new(),
            update_checked: String::new(),
            addons: Vec::new(),
            history: Vec::new(),
            eq_preset: "flat".into(),
            podcasts: Vec::new(),
            podcast_progress: Vec::new(),
            music_dir: String::new(),
            ui_mode: 0,
            subsonic: None,
            subsonic_secret: String::new(),
        });
        // Only the radio favorite shows; the track slot stays out of the radio list.
        assert_eq!(atlas.display().len(), 1);
        assert_eq!(atlas.display()[0].uuid, "r1");
    }

    #[test]
    fn remote_lists_play_a_window_saved_lists_play_whole() {
        let mut atlas = Atlas::new();
        atlas.world = (0..700).map(|i| station(&format!("s{i}"), "US")).collect();
        atlas.show_world(false);
        atlas.set_selection(Some(650), false);
        match atlas.play_selected() {
            Some(Effect::Play(queue, index)) => {
                assert_eq!(queue.len(), 500);
                assert_eq!(queue[index].uuid, "s650");
            }
            other => panic!("{other:?}"),
        }
        atlas.apply_state(State {
            favorites: atlas.world[..3].to_vec(),
            recent: vec![],
            volume: 70,
            output: String::new(),
            allow_fake_ip: false,
            reconnect: false,
            recording: false,
            listenbrainz_token: String::new(),
            update_checked: String::new(),
            addons: Vec::new(),
            history: Vec::new(),
            eq_preset: "flat".into(),
            podcasts: Vec::new(),
            podcast_progress: Vec::new(),
            music_dir: String::new(),
            ui_mode: 0,
            subsonic: None,
            subsonic_secret: String::new(),
        });
        atlas.show_saved(Mode::Favorites);
        atlas.set_selection(Some(2), false);
        assert!(matches!(atlas.play_selected(), Some(Effect::Play(q, 2)) if q.len() == 3));
    }

    #[test]
    fn expansion_stops_after_three_empty_pages() {
        let mut atlas = Atlas::new();
        atlas.world = vec![station("a", "US")];
        assert_eq!(atlas.expansion_done(Ok(vec![station("b", "US")])), Some(1600));
        assert_eq!(atlas.expansion_done(Ok(vec![station("b", "US")])), Some(10_000));
        assert_eq!(atlas.expansion_done(Err("down".into())), Some(30_000));
        assert_eq!(atlas.expansion_done(Ok(vec![])), None);
        atlas.reset_expansion();
        assert!(atlas.can_expand());
    }

    #[test]
    fn empty_texts_follow_the_mode() {
        let mut atlas = Atlas::new();
        atlas.show_saved(Mode::Recent);
        assert_eq!(atlas.empty_text(), "Nenhuma rádio ouvida ainda.");
        atlas.search("xyz");
        assert_eq!(atlas.empty_text(), "Nenhuma estação encontrada para “xyz”.");
        // Clearing the search returns to the world list and asks for the catalog.
        let (ok, effects) = atlas.preview_search("  ");
        assert!(!ok);
        assert_eq!(atlas.mode(), Mode::World);
        assert!(effects.contains(&Effect::SearchText(String::new())));
    }
}
