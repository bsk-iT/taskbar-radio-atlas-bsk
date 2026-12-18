//! Window geometry in DIPs (docs/spec/ui.md §2). The original's Style.space/spacing constants
//! live in the Omarchy shell, so the values below are tuned against its preview.png.

pub const XXS: f32 = 2.0;
pub const XS: f32 = 4.0;
pub const SM: f32 = 6.0;
pub const MD: f32 = 8.0;
pub const EDGE: f32 = MD;
pub const CONTROL: f32 = 28.0;
/// Station row; the original's 64 is trimmed to fit more rows in the panel.
pub const ROW: f32 = 56.0;
pub const CAPTION: f32 = 16.0;
pub const BUTTON: f32 = 32.0;
pub const LOGO: f32 = 38.0;
pub const KNOB: f32 = 12.0;
pub const SCROLLBAR: f32 = 6.0;
pub const OUTPUT_ROW: f32 = 32.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, (self.w - dx * 2.0).max(0.0), (self.h - dy * 2.0).max(0.0))
    }
    pub fn centre(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// The panel above the taskbar widget, in DIPs (brief: vertical, like taskbar-system-bsk's).
pub const PANEL_W: f32 = 420.0;
/// 640 plus the lettering row, so the globe and list keep their size.
pub const PANEL_H: f32 = 676.0;
/// Space between the panel and the taskbar, the same as the tray menu's.
pub const PANEL_GAP: f32 = 12.0;
/// Header lettering: pixel size ("BSK RADIO" & friends, the technique of bsk-tools-iT's logo).
pub const LOGO_PIXEL: f32 = 6.0;

/// 3x5 pixel glyphs for the wordmark letters (the modes spell RADIO / MUSIC / VIDEO / PODCAST).
fn glyph(ch: char) -> [&'static str; 5] {
    match ch {
        'B' => ["XX.", "X.X", "XX.", "X.X", "XX."],
        'S' => ["XXX", "X..", "XXX", "..X", "XXX"],
        'K' => ["X.X", "X.X", "XX.", "X.X", "X.X"],
        'R' => ["XX.", "X.X", "XX.", "X.X", "X.X"],
        'A' => ["XXX", "X.X", "XXX", "X.X", "X.X"],
        'D' => ["XX.", "X.X", "X.X", "X.X", "XX."],
        'I' => ["X", "X", "X", "X", "X"],
        'O' => ["XXX", "X.X", "X.X", "X.X", "XXX"],
        'M' => ["X.X", "XXX", "X.X", "X.X", "X.X"],
        'U' => ["X.X", "X.X", "X.X", "X.X", "XXX"],
        'C' => [".XX", "X..", "X..", "X..", ".XX"],
        'V' => ["X.X", "X.X", "X.X", "X.X", ".X."],
        'E' => ["XXX", "X..", "XX.", "X..", "XXX"],
        'P' => ["XX.", "X.X", "XX.", "X..", "X.."],
        'T' => ["XXX", ".X.", ".X.", ".X.", ".X."],
        '<' => ["..X", ".X.", "X..", ".X.", "..X"],
        '>' => ["X..", ".X.", "..X", ".X.", "X.."],
        _ => ["...", "...", "...", "...", "..."],
    }
}

/// Column spans of a wordmark: (prev-arrow col, next-arrow col, total cols) for hit targets.
pub fn arrow_cols(word: &str) -> (usize, usize, usize) {
    let (mut prev, mut next, mut cols) = (0usize, 0usize, 0usize);
    for ch in word.chars() {
        match ch {
            '<' => prev = cols,
            '>' => next = cols,
            _ => {}
        }
        cols += if ch == ' ' { 3 } else { glyph(ch)[0].len() + 1 };
    }
    (prev, next, cols.saturating_sub(1))
}

/// Pixel rows for a wordmark ("BSK < RADIO >" per UI mode); '.' is an empty cell.
pub fn logo_rows(word: &str) -> Vec<String> {
    let mut rows = vec![String::new(); 5];
    for ch in word.chars() {
        if ch == ' ' {
            for row in &mut rows {
                row.push_str("...");
            }
            continue;
        }
        let g = glyph(ch);
        for (i, row) in rows.iter_mut().enumerate() {
            row.push_str(g[i]);
            row.push('.');
        }
    }
    for row in &mut rows {
        if row.ends_with('.') {
            row.pop();
        }
    }
    rows
}
const TITLE_H: f32 = LOGO_PIXEL * 5.0;
/// Shortest globe worth drawing.
const MAP_MIN: f32 = 120.0;

/// Panel size for a monitor work area, both in DIPs.
pub fn panel_size(work_w: f32, work_h: f32) -> (f32, f32) {
    (PANEL_W.min(work_w - PANEL_GAP * 2.0).max(1.0), PANEL_H.min(work_h - PANEL_GAP * 2.0).max(1.0))
}

/// (left, top, right, bottom) in screen pixels.
pub type Bounds = (i32, i32, i32, i32);

/// Screen edge of the taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Taskbar edge when the system does not report it: the half of the work area the anchor is in.
pub fn guess_edge(anchor: Bounds, work: Bounds) -> Edge {
    if anchor.1 + anchor.3 < work.1 + work.3 {
        Edge::Top
    } else {
        Edge::Bottom
    }
}

/// Work area with the taskbar cut out on its edge: an auto-hidden taskbar lies inside the work
/// area, and a panel placed only by the widget would cover the rest of the bar.
pub fn free_area(work: Bounds, bar: Bounds, edge: Edge) -> Bounds {
    let (mut l, mut t, mut r, mut b) = work;
    match edge {
        Edge::Top => t = t.max(bar.3),
        Edge::Bottom => b = b.min(bar.1),
        Edge::Left => l = l.max(bar.2),
        Edge::Right => r = r.min(bar.0),
    }
    (l, t, r, b)
}

/// Left, top and height of a panel of `size` like the system flyouts: `gap` away from the
/// taskbar and the screen edges, growing away from the bar (down from a top bar, up from a
/// bottom one), aligned to `anchor` on the other axis. The height shrinks to fit `free`.
pub fn panel_position(anchor: Bounds, size: (i32, i32), free: Bounds, edge: Edge, gap: i32) -> (i32, i32, i32) {
    let height = size.1.min(free.3 - free.1 - 2 * gap).max(1);
    let (x_min, y_min) = (free.0 + gap, free.1 + gap);
    let x_max = (free.2 - size.0 - gap).max(x_min);
    let y_max = (free.3 - height - gap).max(y_min);
    let x = match edge {
        Edge::Left => x_min,
        Edge::Right => x_max,
        _ => anchor.2 - size.0,
    };
    let y = match edge {
        Edge::Top => y_min,
        Edge::Bottom => y_max,
        _ => anchor.3 - height,
    };
    (x.clamp(x_min, x_max), y.clamp(y_min, y_max), height)
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub header: Rect,
    /// The equalizer mark and the lettering.
    pub mark: Rect,
    pub title: Rect,
    /// UI-mode switch arrows (`<` / `>` pixel glyphs flanking the mode word), header.
    pub mode_arrows: Vec<Rect>,
    pub search: Rect,
    pub random: Rect,
    /// Everything under the header (the output menu may rise over the globe).
    pub body: Rect,
    pub map: Rect,
    pub globe: Rect,
    pub hint: Rect,
    pub count: Rect,
    pub tabs_bar: Rect,
    pub tabs: Vec<Rect>,
    pub list: Rect,
    pub player: Rect,
    pub logo: Rect,
    pub now_playing: Rect,
    pub track: Rect,
    pub status: Rect,
    pub playing_favorite: Rect,
    pub previous: Rect,
    pub play: Rect,
    pub next: Rect,
    pub stop: Rect,
    pub mute: Rect,
    pub slider: Rect,
    pub output: Rect,
}

impl Layout {
    /// Top to bottom: lettering, search and random, the compact globe, tabs, list, player.
    /// `tab_widths` are the measured tab label widths; `track` says whether a track line shows.
    pub fn new(
        width: f32,
        height: f32,
        tab_widths: &[f32],
        count_width: f32,
        track: bool,
        arrows: (usize, usize, usize),
    ) -> Self {
        let mut l = Layout { width, height, ..Default::default() };
        let header_h = EDGE + TITLE_H + SM + CONTROL + EDGE;
        l.header = Rect::new(0.0, 0.0, width, header_h);
        // No mark icon anymore (F14): the wordmark owns the row and the arrows flank the mode word.
        l.mark = Rect::new(EDGE + XS, EDGE, 0.0, TITLE_H);
        let title_x = l.mark.right() + MD;
        let (prev_col, next_col, total_cols) = arrows;
        let title_w = (total_cols as f32 * LOGO_PIXEL).min((width - EDGE - title_x).max(0.0));
        l.title = Rect::new(title_x, EDGE, title_w, TITLE_H);
        let px = if total_cols > 0 { title_w / total_cols as f32 } else { 0.0 };
        for col in [prev_col, next_col] {
            l.mode_arrows.push(Rect::new(title_x + col as f32 * px, EDGE, 3.0 * px, TITLE_H));
        }
        let row = EDGE + TITLE_H + SM;
        l.random = Rect::new(width - EDGE - CONTROL, row, CONTROL, CONTROL);
        l.search = Rect::new(EDGE, row, (l.random.x - XS - EDGE).max(0.0), CONTROL);
        l.body = Rect::new(0.0, header_h, width, (height - header_h).max(0.0));

        // Player panel (RadioAtlas.qml:2120-2275), pinned to the bottom.
        let transport_w = BUTTON * 4.0;
        let output_w = BUTTON + XS + 116.0 + XS + BUTTON;
        let column_gap = XS + MD;
        let one_column = width - EDGE * 2.0 < transport_w + output_w - 116.0 + KNOB * 2.0 + column_gap;
        let controls_h = if one_column { CONTROL * 2.0 + XS } else { CONTROL };
        let text_h = 18.0 + if track { 17.0 + XXS } else { 0.0 } + CAPTION + XS;
        let player_h = (126f32).max(LOGO.max(text_h) + controls_h + EDGE * 3.0 + MD);
        l.player = Rect::new(0.0, (height - player_h).max(header_h), width, player_h);

        // The globe takes about a third, but the list keeps room for two rows.
        let tabs_h = CONTROL + EDGE * 2.0;
        let room = (l.player.y - header_h - tabs_h).max(0.0);
        // Too short to be usable, the globe and its captions go and the list keeps the space.
        // The lettering row is left out of the share, so the globe keeps the size it had before.
        let map_h = ((height - TITLE_H - SM) * 0.36).clamp(160.0, 260.0).min((room - ROW * 2.0).max(0.0));
        let map_h = if map_h < MAP_MIN { 0.0 } else { map_h };
        l.map = Rect::new(0.0, header_h, width, map_h);
        if map_h > 0.0 {
            l.globe = l.map.inset(EDGE, EDGE);
            let side = EDGE * 2.0;
            l.count =
                Rect::new(l.map.right() - side - count_width, l.map.bottom() - EDGE - CAPTION, count_width, CAPTION);
            l.hint = Rect::new(l.map.x + side, l.count.y, (l.count.x - SM - l.map.x - side).max(0.0), CAPTION);
        }

        l.tabs_bar = Rect::new(0.0, l.map.bottom(), width, tabs_h);
        // Six tabs in the compact panel: shrink the padding before the labels ever wrap.
        let labels_w: f32 = tab_widths.iter().sum();
        let tab_pad = ((width - EDGE * 2.0 - labels_w) / (tab_widths.len().max(1) as f32) / 2.0).clamp(5.0, 14.0);
        let mut x = EDGE;
        for w in tab_widths {
            let w = w + tab_pad * 2.0;
            l.tabs.push(Rect::new(x, l.tabs_bar.y, w, tabs_h));
            x += w;
        }
        l.list = Rect::new(0.0, l.tabs_bar.bottom(), width, (l.player.y - l.tabs_bar.bottom()).max(0.0));

        let p = l.player;
        l.logo = Rect::new(p.x + EDGE, p.y + EDGE * 2.0, LOGO, LOGO);
        l.playing_favorite = Rect::new(p.right() - EDGE - CONTROL, p.y + EDGE * 2.0 - 4.0, CONTROL, CONTROL);
        let text_x = l.logo.right() + MD;
        let text_w = (l.playing_favorite.x - XS - text_x).max(0.0);
        l.now_playing = Rect::new(text_x, p.y + EDGE * 2.0, text_w, 18.0);
        l.track = Rect::new(text_x, l.now_playing.bottom() + XXS, text_w, if track { 17.0 } else { 0.0 });
        let status_y = if track { l.track.bottom() } else { l.now_playing.bottom() } + XXS;
        l.status = Rect::new(text_x, status_y, text_w, CAPTION);

        let bottom = p.bottom() - EDGE - CONTROL;
        let transport_y = if one_column { bottom - CONTROL - XS } else { bottom };
        let mut x = p.x + EDGE;
        for rect in [&mut l.previous, &mut l.play, &mut l.next, &mut l.stop] {
            *rect = Rect::new(x, transport_y, BUTTON, CONTROL);
            x += BUTTON;
        }
        let row_x = if one_column { p.x + EDGE } else { l.stop.right() + column_gap };
        l.output = Rect::new(p.right() - EDGE - BUTTON, bottom, BUTTON, CONTROL);
        l.mute = Rect::new(row_x, bottom, BUTTON, CONTROL);
        l.slider =
            Rect::new(l.mute.right() + XS, bottom, (l.output.x - XS - l.mute.right() - XS).max(KNOB * 2.0), CONTROL);
        l
    }

    /// The output menu above the speaker button (RadioAtlas.qml:2432-2530).
    pub fn output_menu(&self, rows: usize) -> (Rect, Rect) {
        let s = self.body;
        let width = (300f32).min(s.w - MD * 2.0);
        let title = CAPTION + SM;
        let available = (self.output.y - XS - SM - MD * 2.0 - title - s.y).max(0.0);
        let list_h = (rows as f32 * OUTPUT_ROW).min(320.0).min(available);
        let height = title + list_h + MD * 2.0;
        let x = (s.x + SM).max((s.right() - width - SM).min(self.output.centre().0 - width / 2.0));
        let menu = Rect::new(x, self.output.y - height - XS, width, height);
        (menu, Rect::new(menu.x + MD, menu.y + MD + title, width - MD * 2.0, list_h))
    }

    /// Row index under a list point for a scroll offset.
    pub fn row_at(&self, y: f32, scroll: f32, count: usize) -> Option<usize> {
        if y < self.list.y || y >= self.list.bottom() {
            return None;
        }
        let index = ((y - self.list.y + scroll) / ROW) as usize;
        (index < count).then_some(index)
    }

    pub fn max_scroll(&self, count: usize) -> f32 {
        (count as f32 * ROW - self.list.h).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_fits_the_work_area_and_opens_away_from_the_taskbar() {
        assert_eq!(panel_size(1920.0, 1032.0), (420.0, 676.0));
        assert_eq!(panel_size(1280.0, 560.0), (420.0, 536.0));
        let size = (420, 676);
        // Bottom taskbar: right edge on the widget's right, bottom 12 px above the bar.
        let widget = (1700, 1032, 1800, 1080);
        let free = free_area((0, 0, 1920, 1032), (0, 1032, 1920, 1080), Edge::Bottom);
        assert_eq!(panel_position(widget, size, free, Edge::Bottom, 12), (1380, 344, 676));
        // Top taskbar: 12 px below it.
        let free = free_area((0, 48, 1920, 1080), (0, 0, 1920, 48), Edge::Top);
        assert_eq!(panel_position((1700, 0, 1800, 48), size, free, Edge::Top, 12), (1380, 60, 676));
        // A widget near the left edge keeps the gap from the screen edge.
        let free = (0, 0, 1920, 1032);
        assert_eq!(panel_position((0, 1032, 100, 1080), size, free, Edge::Bottom, 12).0, 12);
        // A short screen shrinks the panel, gap kept on both sides.
        assert_eq!(panel_position(widget, size, (0, 0, 1920, 600), Edge::Bottom, 12), (1380, 12, 576));
        // Auto-hidden bottom taskbar inside the work area, widget inside the bar: never covered.
        let free = free_area((0, 0, 1920, 1080), (0, 1032, 1920, 1080), Edge::Bottom);
        let (_, y, h) = panel_position((1700, 1038, 1724, 1074), size, free, Edge::Bottom, 12);
        assert_eq!(y + h, 1020);
        // Left and right taskbars: beside them.
        let free = free_area((0, 0, 1920, 1080), (0, 0, 48, 1080), Edge::Left);
        assert_eq!(panel_position((10, 900, 38, 930), size, free, Edge::Left, 12), (60, 254, 676));
        let free = free_area((0, 0, 1920, 1080), (1872, 0, 1920, 1080), Edge::Right);
        assert_eq!(panel_position((1880, 900, 1910, 930), size, free, Edge::Right, 12).0 + 420, 1860);
        assert_eq!(guess_edge((1700, 0, 1800, 48), (0, 0, 1920, 1080)), Edge::Top);
    }

    #[test]
    fn lettering_row_keeps_the_globe_and_list_sizes() {
        // 640 without the row: globe 230.4, list = whatever was left; the row adds exactly 36.
        let l = Layout::new(420.0, 676.0, &[40.0, 60.0, 50.0], 70.0, false, (17, 27, 31));
        assert!((l.map.h - 640.0 * 0.36).abs() < 0.01);
        assert_eq!(l.header.h, CONTROL + EDGE * 2.0 + TITLE_H + SM);
    }

    #[test]
    fn lettering_rows_align_and_fit_the_header() {
        for word in ["BSK < RADIO >", "BSK < MUSIC >", "BSK < VIDEO >", "BSK < PODCAST >"] {
            let rows = logo_rows(word);
            assert!(rows.iter().all(|row| row.len() == rows[0].len()), "{word}");
            assert!(rows.iter().any(|row| row.contains('X')), "{word}");
        }
        let l = Layout::new(420.0, 676.0, &[40.0, 60.0, 50.0], 70.0, false, arrow_cols("BSK < RADIO >"));
        assert!(l.title.right() <= l.width - EDGE && l.title.bottom() < l.search.y);
        assert_eq!(l.mode_arrows.len(), 2);
        assert_eq!(l.search.bottom() + EDGE, l.header.bottom());
    }

    #[test]
    fn stacks_globe_tabs_list_and_player() {
        let l = Layout::new(420.0, 640.0, &[40.0, 60.0, 50.0], 70.0, false, (17, 27, 31));
        assert_eq!(l.map.y, l.header.bottom());
        assert_eq!(l.tabs_bar.y, l.map.bottom());
        assert_eq!(l.list.y, l.tabs_bar.bottom());
        assert_eq!(l.list.bottom(), l.player.y);
        assert_eq!(l.player.bottom(), 640.0);
        assert!(l.globe.h >= 160.0 - EDGE * 2.0 && l.list.h >= ROW * 2.0);
        // A short panel keeps the list over the globe.
        let l = Layout::new(420.0, 480.0, &[40.0, 60.0, 50.0], 70.0, true, (17, 27, 31));
        assert!(l.list.h >= ROW * 2.0 - 0.5);
        assert_eq!(l.row_at(l.list.y + 10.0, ROW * 2.0, 10), Some(2));
        assert_eq!(l.row_at(l.list.y + 10.0, 0.0, 0), None);
        // Too short for the globe: it and its captions go, nothing lands in the header.
        let l = Layout::new(420.0, 264.0, &[40.0, 60.0, 50.0], 70.0, false, (17, 27, 31));
        assert_eq!(l.map.h, 0.0);
        assert!(l.globe.w == 0.0 && l.hint.w == 0.0 && l.count.w == 0.0);
        assert_eq!(l.tabs_bar.y, l.header.bottom());
        assert!(!l.globe.contains(200.0, 30.0));
    }

    #[test]
    fn output_menu_stays_inside_the_panel() {
        let l = Layout::new(420.0, 640.0, &[40.0, 60.0, 50.0], 70.0, true, (17, 27, 31));
        let (menu, list) = l.output_menu(40);
        assert!(menu.x >= 0.0 && menu.right() <= 420.0 && menu.y >= l.body.y);
        assert!(menu.bottom() <= l.output.y);
        assert!(list.h <= 320.0);
    }
}
