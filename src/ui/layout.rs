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
pub const PANEL_H: f32 = 640.0;
/// Space between the panel and the taskbar.
pub const PANEL_GAP: f32 = 8.0;
/// Shortest globe worth drawing.
const MAP_MIN: f32 = 120.0;

/// Panel size for a monitor work area, both in DIPs.
pub fn panel_size(work_w: f32, work_h: f32) -> (f32, f32) {
    (PANEL_W.min(work_w - PANEL_GAP * 2.0).max(1.0), PANEL_H.min(work_h - PANEL_GAP * 2.0).max(1.0))
}

/// Left, top and height of a panel of `size` right-aligned to `anchor` (left, top, right,
/// bottom): above a widget in the lower half of the work area (left, top, right, bottom),
/// below one in the upper half, so an auto-hidden top taskbar is not covered either. The
/// height shrinks to the space between the widget and the far edge of the work area.
pub fn panel_position(
    anchor: (i32, i32, i32, i32),
    size: (i32, i32),
    work: (i32, i32, i32, i32),
    gap: i32,
) -> (i32, i32, i32) {
    let x = (anchor.2 - size.0).clamp(work.0, (work.2 - size.0).max(work.0));
    let below = anchor.1 + anchor.3 < work.1 + work.3;
    let (low, high) = if below { (anchor.3.max(work.1) + gap, work.3) } else { (work.1, anchor.1.min(work.3) - gap) };
    let height = size.1.min(high - low).max(1);
    (x, if below { low } else { high - height }, height)
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub header: Rect,
    pub search: Rect,
    pub random: Rect,
    /// Everything under the header (the output menu may rise over the globe).
    pub body: Rect,
    pub map: Rect,
    pub globe: Rect,
    pub hint: Rect,
    pub count: Rect,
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
    /// Top to bottom: search and random, the compact globe, tabs, list, player.
    /// `tab_widths` are the measured tab label widths; `track` says whether a track line shows.
    pub fn new(width: f32, height: f32, tab_widths: [f32; 3], count_width: f32, track: bool) -> Self {
        let mut l = Layout { width, height, ..Default::default() };
        let header_h = CONTROL + EDGE * 2.0;
        l.header = Rect::new(0.0, 0.0, width, header_h);
        l.random = Rect::new(width - EDGE - CONTROL, EDGE, CONTROL, CONTROL);
        l.search = Rect::new(EDGE, EDGE, (l.random.x - XS - EDGE).max(0.0), CONTROL);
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
        let map_h = (height * 0.36).clamp(160.0, 260.0).min((room - ROW * 2.0).max(0.0));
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
        let tab_pad = 14.0;
        let mut x = EDGE;
        for (i, w) in tab_widths.iter().enumerate() {
            l.tabs[i] = Rect::new(x, l.tabs_bar.y, w + tab_pad * 2.0, tabs_h);
            x += w + tab_pad * 2.0;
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
    fn panel_fits_the_work_area_and_sits_above_the_widget() {
        assert_eq!(panel_size(1920.0, 1032.0), (420.0, 640.0));
        assert_eq!(panel_size(1280.0, 560.0), (420.0, 544.0));
        // Right edge on the widget's right, bottom 8 px above a bottom taskbar.
        let widget = (1700, 1032, 1800, 1080);
        assert_eq!(panel_position(widget, (420, 640), (0, 0, 1920, 1032), 8), (1380, 384, 640));
        // A taskbar at the top: the panel opens 8 px below it.
        assert_eq!(panel_position((1700, 0, 1800, 48), (420, 640), (0, 48, 1920, 1080), 8), (1380, 56, 640));
        // A widget near the left edge or a short screen keeps the panel on screen.
        assert_eq!(panel_position((0, 1032, 100, 1080), (420, 640), (0, 0, 1920, 1032), 8), (0, 384, 640));
        assert_eq!(panel_position(widget, (420, 640), (0, 0, 1920, 600), 8), (1380, 0, 592));
        // An auto-hidden top taskbar leaves the work area at y 0: still below it, shortened so
        // it never covers the taskbar.
        assert_eq!(panel_position((1700, 0, 1800, 48), (420, 640), (0, 0, 1920, 1080), 8), (1380, 56, 640));
        assert_eq!(panel_position((1700, 0, 1800, 48), (420, 640), (0, 0, 1920, 640), 8), (1380, 56, 584));
    }

    #[test]
    fn stacks_globe_tabs_list_and_player() {
        let l = Layout::new(420.0, 640.0, [40.0, 60.0, 50.0], 70.0, false);
        assert_eq!(l.map.y, l.header.bottom());
        assert_eq!(l.tabs_bar.y, l.map.bottom());
        assert_eq!(l.list.y, l.tabs_bar.bottom());
        assert_eq!(l.list.bottom(), l.player.y);
        assert_eq!(l.player.bottom(), 640.0);
        assert!(l.globe.h >= 160.0 - EDGE * 2.0 && l.list.h >= ROW * 2.0);
        // A short panel keeps the list over the globe.
        let l = Layout::new(420.0, 480.0, [40.0, 60.0, 50.0], 70.0, true);
        assert!(l.list.h >= ROW * 2.0 - 0.5);
        assert_eq!(l.row_at(l.list.y + 10.0, ROW * 2.0, 10), Some(2));
        assert_eq!(l.row_at(l.list.y + 10.0, 0.0, 0), None);
        // Too short for the globe: it and its captions go, nothing lands in the header.
        let l = Layout::new(420.0, 264.0, [40.0, 60.0, 50.0], 70.0, false);
        assert_eq!(l.map.h, 0.0);
        assert!(l.globe.w == 0.0 && l.hint.w == 0.0 && l.count.w == 0.0);
        assert_eq!(l.tabs_bar.y, l.header.bottom());
        assert!(!l.globe.contains(200.0, 30.0));
    }

    #[test]
    fn output_menu_stays_inside_the_panel() {
        let l = Layout::new(420.0, 640.0, [40.0, 60.0, 50.0], 70.0, true);
        let (menu, list) = l.output_menu(40);
        assert!(menu.x >= 0.0 && menu.right() <= 420.0 && menu.y >= l.body.y);
        assert!(menu.bottom() <= l.output.y);
        assert!(list.h <= 320.0);
    }
}
