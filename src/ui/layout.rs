//! Window geometry in DIPs (docs/spec/ui.md §2). The original's Style.space/spacing constants
//! live in the Omarchy shell, so the values below are tuned against its preview.png.

pub const XXS: f32 = 2.0;
pub const XS: f32 = 4.0;
pub const SM: f32 = 6.0;
pub const MD: f32 = 8.0;
pub const EDGE: f32 = MD;
pub const CONTROL: f32 = 28.0;
pub const ROW: f32 = 64.0;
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

/// Preferred window size for a monitor work area, both in DIPs (RadioAtlas.qml:152-163; the
/// work area already excludes the taskbar, like Hyprland's reserved edges).
pub fn preferred_size(work_w: f32, work_h: f32) -> (f32, f32) {
    ((1180f32).min(work_w - 60.0).max(1.0), (760f32).min(work_h - 80.0).max(1.0))
}

pub fn minimum_size(preferred: (f32, f32)) -> (f32, f32) {
    (preferred.0.min(800.0), preferred.1.min(560.0))
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub header: Rect,
    pub title: Rect,
    pub search: Rect,
    pub random: Rect,
    pub help: Rect,
    pub close: Rect,
    pub body: Rect,
    pub map: Rect,
    pub globe: Rect,
    pub zoom_in: Rect,
    pub zoom_out: Rect,
    pub hint: Rect,
    pub count: Rect,
    pub sidebar: Rect,
    pub tabs_bar: Rect,
    pub tabs: [Rect; 3],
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
    /// `tab_widths` are the measured tab label widths; `track` says whether a track line shows.
    pub fn new(width: f32, height: f32, tab_widths: [f32; 3], count_width: f32, track: bool) -> Self {
        let mut l = Layout { width, height, ..Default::default() };
        let header_h = CONTROL + EDGE * 2.0;
        l.header = Rect::new(0.0, 0.0, width, header_h);
        let top = EDGE;
        l.close = Rect::new(width - EDGE - CONTROL, top, CONTROL, CONTROL);
        l.help = Rect::new(l.close.x - XS - CONTROL, top, CONTROL, CONTROL);
        l.random = Rect::new(l.help.x - XS - CONTROL, top, CONTROL, CONTROL);
        let search_w = (330f32).min(width * 0.32);
        l.search = Rect::new(l.random.x - SM - search_w, top, search_w, CONTROL);
        l.title = Rect::new(EDGE, top, (l.search.x - SM - EDGE).max(0.0), CONTROL);
        l.body = Rect::new(0.0, header_h, width, (height - header_h).max(0.0));

        let tab_pad = 14.0;
        let tabs_w: f32 = tab_widths.iter().map(|w| w + tab_pad * 2.0).sum();
        let sidebar_w = width.min((tabs_w + EDGE * 2.0).max((390f32).min(width * 0.39)));
        l.sidebar = Rect::new(width - sidebar_w, header_h, sidebar_w, l.body.h);
        l.map = Rect::new(0.0, header_h, (l.sidebar.x - 1.0).max(0.0), l.body.h);
        l.globe = l.map.inset(EDGE, EDGE);

        let overlay = EDGE * 2.0;
        let side = overlay + 3.0;
        l.count =
            Rect::new(l.map.right() - side - count_width, l.map.bottom() - overlay - CAPTION, count_width, CAPTION);
        l.hint = Rect::new(l.map.x + side, l.count.y, (l.count.x - SM - l.map.x - side).max(0.0), CAPTION);
        let zoom_w = 34.0;
        l.zoom_out = Rect::new(l.map.right() - side - zoom_w, l.count.y - SM - 34.0, zoom_w, 34.0);
        l.zoom_in = Rect::new(l.zoom_out.x, l.zoom_out.y - 35.0, zoom_w, 34.0);

        let s = l.sidebar;
        l.tabs_bar = Rect::new(s.x, s.y, s.w, CONTROL + EDGE * 2.0);
        let mut x = s.x + EDGE;
        for (i, w) in tab_widths.iter().enumerate() {
            l.tabs[i] = Rect::new(x, s.y, w + tab_pad * 2.0, l.tabs_bar.h);
            x += w + tab_pad * 2.0;
        }

        // Player panel (RadioAtlas.qml:2120-2275).
        let transport_w = BUTTON * 4.0;
        let output_w = BUTTON + XS + 116.0 + XS + BUTTON;
        let column_gap = XS + MD;
        let one_column = s.w - EDGE * 2.0 < transport_w + output_w - 116.0 + KNOB * 2.0 + column_gap;
        let controls_h = if one_column { CONTROL * 2.0 + XS } else { CONTROL };
        let text_h = 18.0 + if track { 17.0 + XXS } else { 0.0 } + CAPTION + XS;
        let panel_h = (126f32).max(LOGO.max(text_h) + controls_h + EDGE * 3.0 + MD);
        l.player = Rect::new(s.x, s.bottom() - panel_h, s.w, panel_h);
        l.list = Rect::new(s.x, l.tabs_bar.bottom(), s.w, (l.player.y - l.tabs_bar.bottom()).max(0.0));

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
        let row_right = p.right() - EDGE;
        l.output = Rect::new(row_right - BUTTON, bottom, BUTTON, CONTROL);
        l.mute = Rect::new(row_x, bottom, BUTTON, CONTROL);
        l.slider =
            Rect::new(l.mute.right() + XS, bottom, (l.output.x - XS - l.mute.right() - XS).max(KNOB * 2.0), CONTROL);
        l
    }

    /// The output menu above the speaker button (RadioAtlas.qml:2432-2530).
    pub fn output_menu(&self, rows: usize) -> (Rect, Rect) {
        let s = self.sidebar;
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
    fn preferred_size_fits_the_work_area() {
        assert_eq!(preferred_size(1920.0, 1032.0), (1180.0, 760.0));
        assert_eq!(preferred_size(1280.0, 680.0), (1180.0, 600.0));
        assert_eq!(minimum_size((1180.0, 600.0)), (800.0, 560.0));
    }

    #[test]
    fn sidebar_takes_39_percent_up_to_390_and_the_map_shrinks() {
        let l = Layout::new(1180.0, 760.0, [40.0, 60.0, 50.0], 70.0, false);
        assert_eq!(l.sidebar.w, 390.0);
        assert_eq!(l.map.w, 1180.0 - 390.0 - 1.0);
        let l = Layout::new(800.0, 560.0, [40.0, 60.0, 50.0], 70.0, false);
        assert_eq!(l.sidebar.w, 312.0);
        assert!(l.list.h > 0.0 && l.player.h >= 126.0);
        // Rows: hit testing honours the scroll offset and the row count.
        assert_eq!(l.row_at(l.list.y + 10.0, ROW * 2.0, 10), Some(2));
        assert_eq!(l.row_at(l.list.y + 10.0, 0.0, 0), None);
    }

    #[test]
    fn output_menu_stays_inside_the_sidebar() {
        let l = Layout::new(1180.0, 760.0, [40.0, 60.0, 50.0], 70.0, true);
        let (menu, list) = l.output_menu(40);
        assert!(menu.x >= l.sidebar.x && menu.right() <= l.sidebar.right());
        assert!(menu.bottom() <= l.output.y);
        assert!(list.h <= 320.0);
    }
}
