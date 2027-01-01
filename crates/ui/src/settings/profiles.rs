//! One-click starting points. Preserve the selected screen, devices, storage,
//! encoder preferences and notification settings.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Profile {
    Games,
    Guide,
    Compact,
}

impl Profile {
    fn apply(self, v: &mut Video, screen: (u32, u32)) {
        let compact = self == Self::Compact;
        v.fps = if compact { 30 } else { 60 };
        v.quality = if compact { Quality::Balanced } else { Quality::High };
        v.size = if compact && screen.0.min(screen.1) > 1080 { Size::Height(1080) } else { Size::Native };
        v.guide = self == Self::Guide;
        v.cursor = true;
        v.constant = true;
    }
}

impl Settings {
    pub(super) fn profiles(&mut self, f: &mut Form, video: &mut Video, screen: (u32, u32)) {
        let y = f.y;
        let w = (f.w - 20.) / 3.;
        let t = f.ui.t;
        if self.previous_profile.is_some() {
            let label = tr("Вернуть прежние", "Undo preset");
            let width = f.ui.button_width(label, None);
            if f.ui.button(id("undo recording profile", 0), rect(f.x + f.w - width, y - 45., width, 32.), label, None, Kind::Ghost) {
                let old = self.previous_profile.take().unwrap();
                // Undo only the fields a preset can change. In particular,
                // never undo a later change of capture source.
                (video.fps, video.quality, video.size, video.guide, video.cursor, video.constant) =
                    (old.fps, old.quality, old.size, old.guide, old.cursor, old.constant);
                f.ui.s.again = true;
            }
        }
        let options = [
            (Profile::Games, '\u{e7fc}', tr("Игры", "Games"), tr("60 FPS · исходный размер", "60 FPS · native size")),
            (Profile::Guide, '\u{e7c9}', tr("Гайды", "Tutorials"), tr("60 FPS · запись кликов", "60 FPS · track clicks")),
            (Profile::Compact, '\u{eba0}', tr("Экономия", "Efficient"), tr("30 FPS · до 1080p", "30 FPS · up to 1080p")),
        ];
        for (n, (mode, glyph, label, note)) in options.into_iter().enumerate() {
            let r = rect(f.x + (w + 10.) * n as f32, y + 6., w, 78.);
            let mut next = video.clone();
            mode.apply(&mut next, screen);
            let on = &next == video;
            let touch = f.ui.control(id("video profile", n), r);
            let hover = f.ui.ease(id("profile hover", n), if touch.hot { 1. } else { 0. });
            let fill = if on { t.panel.mix(t.accent, if t.dark { 0.075 } else { 0.11 }) } else { t.panel.mix(t.hover, hover * 0.5) };
            f.ui.c.fill(r, 9., fill);
            f.ui.c.stroke(r, 9., if touch.focused { 2. } else { 1. }, if on || touch.focused { t.accent } else { t.line.mix(t.muted, hover * 0.5) });
            f.ui.c.icon(rect(r.x + 12., r.y + 10., 20., 24.), glyph, Style::Icon, if on { t.accent_text } else { t.muted });
            f.ui.text(rect(r.x + 41., r.y + 10., r.w - 64., 24.), label, Style::Strong, t.text);
            if on {
                f.ui.c.icon(rect(r.right() - 28., r.y + 10., 18., 24.), '\u{e73e}', Style::IconSmall, t.accent_text);
            }
            f.ui.text(rect(r.x + 13., r.y + 39., r.w - 24., 24.), note, Style::Small, t.muted);
            if touch.clicked && !on {
                self.previous_profile = Some(std::mem::replace(video, next));
                f.ui.s.again = true;
            }
        }
        f.y += 102.;
        f.first = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles_preserve_window_privacy_and_never_upscale() {
        let mut v = Video { target: Target::Game, codec: CodecWish::Hevc, ..Default::default() };
        Profile::Compact.apply(&mut v, (1280, 720));
        assert_eq!((v.size, v.fps), (Size::Native, 30));
        Profile::Compact.apply(&mut v, (2160, 3840));
        assert_eq!(v.size, Size::Height(1080));
        assert!(!v.guide);
        Profile::Guide.apply(&mut v, (2560, 1440));
        assert!(v.guide && v.constant);
        assert_eq!(v.target, Target::Game);
        assert_eq!(v.codec, CodecWish::Hevc);
        Profile::Games.apply(&mut v, (2560, 1440));
        assert!(!v.guide);
    }
}
