//! Holografik kayıt katmanının saf çizimi: `Renderer::render(&mut Pixmap, &HudFrame)`.
//!
//! Katmanlar: (1) önceden bulanıklaştırılmış koyu zemin (önbellekli),
//! (2) çizgi sanatı ayrı bir tuvale çizilir, (3) çizgi tuvalinin dörtte bir
//! çözünürlüklü bulanık kopyası "Plus" ile eklenerek ucuz bir parlama elde
//! edilir, (4) net çizgiler, (5) yazılar. Bütün tuvaller ölçek değişene kadar
//! yeniden kullanılır.

use std::f32::consts::{PI, TAU};

use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke,
    Transform,
};

use super::text::TextRenderer;

/// Mantıksal tuval boyutu (parlama dahil).
pub const W: f32 = 480.0;
pub const H: f32 = 150.0;
const CX: f32 = W / 2.0;
const CY: f32 = H / 2.0;

const R_TICK: f32 = 53.0;
const R_DASH: f32 = 46.0;
const R_ARC: f32 = 39.5;
const R_SCAN: f32 = 29.0;
const R_RAY0: f32 = 20.5;
const RAY_MAX: f32 = 15.0;
const R_INNER: f32 = 17.0;
const N_RAYS: usize = 56;

const LINE_IN: f32 = 68.0; // yan çizginin merkeze uzaklığı
const LINE_OUT_X: f32 = 24.0; // yan çizginin kenara uzaklığı
const TEXT_X: f32 = 36.0;
const TEXT_BASE: f32 = 68.5;
const TEXT_BASE2: f32 = 89.0;
const TEXT_PX: f32 = 11.5;
const TEXT_TRACK: f32 = 1.5;


/// Parlama küçültme oranı; `glow_composite` bu değere göre sabit ağırlık kullanır.
const GLOW_DIV: u32 = 4;
/// Parlama gücü.
/// Her karede yeniden hesaplanan merkez bölgenin yarı genişliği (mantıksal px).
const CENTER_HALF: f32 = 80.0;

/// Yazı durumunun ucuz özeti (değişince bütün tuval kirli sayılır).
fn text_hash(label: &str, right: &str, dim: bool, alpha: f32, rgb: [u8; 3]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: u8| {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    label.bytes().for_each(&mut eat);
    eat(0xff);
    right.bytes().for_each(&mut eat);
    eat(dim as u8);
    eat((alpha * 255.0) as u8);
    rgb.iter().for_each(|&b| eat(b));
    h
}

/// Bir karenin bütün girdileri. Zaman ve karışımlar çağıranda hesaplanır.
#[derive(Clone, Debug)]
pub struct HudFrame<'a> {
    /// Saniye cinsinden sürekli zaman (dalgalanmalar için).
    pub t: f32,
    /// Giriş/çıkış ilerlemesi 0..1 (doğrusal).
    pub appear: f32,
    /// Çıkış animasyonu mu?
    pub exiting: bool,
    /// 0 = sönük (Arming) .. 1 = canlı (Listening).
    pub activity: f32,
    /// İşleniyor karışımı 0..1.
    pub working: f32,
    /// Model yükleniyor karışımı 0..1.
    pub loading: f32,
    /// Yükleme oranı; None = belirsiz.
    pub progress: Option<f32>,
    /// Hata rengi karışımı 0..1.
    pub error: f32,
    /// Hata titreşimi 0..1.
    pub shake: f32,
    /// Halkaların birikmiş dönüş evresi (hız değişince sıçramasın diye).
    pub spin: f32,
    /// Yumuşatılmış seviyeler.
    pub levels: [f32; 16],
    /// Sol etiket (zaten büyük harf).
    pub label: &'a str,
    /// Sağ metin (geçen süre veya yüzde).
    pub right: &'a str,
    /// Sağ metin sönük mü (kayıt bitti).
    pub right_dim: bool,
}

/// cubic-bezier(0.22, 1, 0.36, 1) eşdeğeri yumuşak çıkış.
pub fn ease_out(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0 || x >= 1.0 {
        return x;
    }
    let (x1, y1, x2, y2) = (0.22f32, 1.0f32, 0.36f32, 1.0f32);
    let bx =
        |t: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * x1 + 3.0 * (1.0 - t) * t * t * x2 + t * t * t;
    let by =
        |t: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * y1 + 3.0 * (1.0 - t) * t * t * y2 + t * t * t;
    // İkiye bölme: x(t) monoton.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..22 {
        let mid = 0.5 * (lo + hi);
        if bx(mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    by(0.5 * (lo + hi))
}

/// Gecikmeli yerel ilerleme: `appear` d'den başlar, `span` sürede tamamlanır.
fn local(appear: f32, d: f32, span: f32) -> f32 {
    ((appear - d) / span).clamp(0.0, 1.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp(a[0], b[0], t),
        lerp(a[1], b[1], t),
        lerp(a[2], b[2], t),
    ]
}

/// 0 = tepe, saat yönü. Mantıksal koordinat.
fn polar(r: f32, a: f32) -> (f32, f32) {
    (CX + r * a.sin(), CY - r * a.cos())
}

/// Yay ekler (a0 → a1, radyan, saat yönü), kübik Bézier parçalarıyla.
fn arc(pb: &mut PathBuilder, r: f32, a0: f32, a1: f32) {
    if a1 <= a0 {
        return;
    }
    let n = ((a1 - a0) / (PI / 2.0)).ceil().max(1.0) as usize;
    let step = (a1 - a0) / n as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let (x0, y0) = polar(r, a0);
    pb.move_to(x0, y0);
    let mut a = a0;
    for _ in 0..n {
        let b = a + step;
        let (px, py) = polar(r, a);
        let (qx, qy) = polar(r, b);
        let (c1x, c1y) = (px + k * r * a.cos(), py + k * r * a.sin());
        let (c2x, c2y) = (qx - k * r * b.cos(), qy - k * r * b.sin());
        pb.cubic_to(c1x, c1y, c2x, c2y, qx, qy);
        a = b;
    }
}

struct StaticParams {
    pi: f32,
    pt: f32,
    po: f32,
    pl: f32,
    pbk: f32,
    m: f32,
    error: f32,
}

/// Ölçek halkasının tikleri (0..`upto` turu kadar).
fn ticks(pb: &mut PathBuilder, upto: f32, n: usize) {
    for j in 0..n {
        let frac = j as f32 / n as f32;
        if frac > upto {
            break;
        }
        let a = frac * TAU;
        let len = if j % (n / 12).max(1) == 0 { 4.5 } else { 2.2 };
        let (x0, y0) = polar(R_TICK - 0.6, a);
        let (x1, y1) = polar(R_TICK - 0.6 - len, a);
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
    }
}

pub struct Renderer {
    scale: f32,
    w: u32,
    h: u32,
    lines: Pixmap,
    static_layer: Pixmap,
    static_key: Option<(u32, u32)>,
    comp_cache: Pixmap,
    comp_key: Option<(u32, u32)>,
    text_hash: u64,
    last_center: bool,
    /// Merkez-bölge kısayolu açık mı (testte kapatılıp sonuç karşılaştırılır).
    partial: bool,
    small: Vec<u8>,
    sw: usize,
    sh: usize,
    scratch: Vec<u8>,
    mask: Vec<u8>,
    backdrop: Pixmap,
    text: TextRenderer,
    pb: Option<PathBuilder>,
    pal: super::theme::Palette,
    density: super::theme::Density,
    /// Sessizlik geri sayımı: kalan oran 0..1 (None = gösterme).
    countdown: Option<f32>,
}

impl Renderer {
    /// `scale` = DPI / 96.
    pub fn new(scale: f32) -> Self {
        let mut r = Self {
            scale: 0.0,
            w: 1,
            h: 1,
            lines: Pixmap::new(1, 1).expect("pixmap"),
            static_layer: Pixmap::new(1, 1).expect("pixmap"),
            static_key: None,
            comp_cache: Pixmap::new(1, 1).expect("pixmap"),
            comp_key: None,
            text_hash: 0,
            last_center: false,
            partial: true,
            small: Vec::new(),
            sw: 1,
            sh: 1,
            scratch: Vec::new(),
            mask: Vec::new(),
            backdrop: Pixmap::new(1, 1).expect("pixmap"),
            text: TextRenderer::new(),
            pb: Some(PathBuilder::with_capacity(512, 1024)),
            pal: super::theme::palette(super::theme::ThemeId::Jarvis),
            density: super::theme::Density::Normal,
            countdown: None,
        };
        r.set_scale(scale);
        r
    }

    /// Fiziksel piksel boyutu.
    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// Tema/yoğunluk değişince önbellekleri geçersiz kılar ve zemini yeniden kurar.
    pub fn set_theme(&mut self, theme: super::theme::ThemeId, density: super::theme::Density) {
        let pal = super::theme::palette(theme);
        let same = (self.pal.col, self.pal.line_w, self.pal.tick_n) == (pal.col, pal.line_w, pal.tick_n);
        self.density = density;
        if same && self.pal.backdrop == pal.backdrop {
            return;
        }
        self.pal = pal;
        self.static_key = None;
        self.comp_key = None;
        self.build_backdrop();
    }

    /// Sessizlik geri sayımı (kalan oran); `None` = gizle.
    pub fn set_countdown(&mut self, c: Option<f32>) {
        self.countdown = c.map(|v| v.clamp(0.0, 1.0));
    }

    pub fn has_font(&self) -> bool {
        self.text.has_font()
    }

    /// Ölçek değişirse bütün tuvalleri yeniden oluşturur (yalnız gösterimde).
    pub fn set_scale(&mut self, scale: f32) {
        let scale = scale.clamp(0.5, 4.0);
        if (scale - self.scale).abs() < 1e-3 {
            return;
        }
        self.scale = scale;
        self.w = (W * scale).ceil() as u32;
        self.h = (H * scale).ceil() as u32;
        self.lines = Pixmap::new(self.w, self.h).expect("pixmap");
        self.static_layer = Pixmap::new(self.w, self.h).expect("pixmap");
        self.static_key = None;
        self.comp_cache = Pixmap::new(self.w, self.h).expect("pixmap");
        self.comp_key = None;
        let sw = self.w.div_ceil(GLOW_DIV);
        let sh = self.h.div_ceil(GLOW_DIV);
        self.sw = sw as usize;
        self.sh = sh as usize;
        self.small = vec![0; (sw * sh) as usize];
        self.scratch = vec![0; (sw * sh) as usize];
        self.mask = vec![0; (sw * sh) as usize];
        self.build_backdrop();
    }

    fn build_backdrop(&mut self) {
        let s = self.scale;
        let mut bd = Pixmap::new(self.w, self.h).expect("pixmap");
        let ts = Transform::from_scale(s, s);
        // Kapsül ve daire önce opak çizilir (örtüşme dikiş bırakmasın), sonra
        // tek bir saydamlıkla çarpılır.
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        let bdc = self.pal.backdrop;
        paint.set_color(Color::from_rgba(bdc[0], bdc[1], bdc[2], 1.0).unwrap());
        let mut pb = PathBuilder::new();
        capsule(&mut pb, 14.0, 50.0, W - 14.0, 100.0);
        if let Some(p) = pb.finish() {
            bd.fill_path(&p, &paint, FillRule::Winding, ts, None);
        }
        if let Some(p) = PathBuilder::from_circle(CX, CY, 63.0) {
            bd.fill_path(&p, &paint, FillRule::Winding, ts, None);
        }
        for v in bd.data_mut() {
            *v = ((*v as f32 * self.pal.backdrop_a / 255.0) + 0.5) as u8; // α ≈ 0.78
        }
        let r = (3.0 * s).round().max(1.0) as usize;
        let mut tmp = vec![0u8; bd.data().len()];
        let (w, h) = (self.w as usize, self.h as usize);
        for _ in 0..3 {
            box_blur(bd.data_mut(), w, h, 4, r, &mut tmp);
        }
        self.backdrop = bd;
    }

    fn stroke_with(
        &mut self,
        build: impl FnOnce(&mut PathBuilder),
        rgb: [f32; 3],
        alpha: f32,
        width: f32,
        ts: Transform,
    ) {
        if alpha <= 0.004 {
            return;
        }
        let mut pb = self.pb.take().unwrap_or_default();
        build(&mut pb);
        match pb.finish() {
            Some(path) => {
                let mut paint = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                paint.set_color(rgba(rgb, alpha));
                let stroke = Stroke {
                    width: width * self.pal.line_w,
                    line_cap: if self.pal.round { LineCap::Round } else { LineCap::Butt },
                    ..Default::default()
                };
                self.lines.stroke_path(&path, &paint, &stroke, ts, None);
                self.pb = Some(path.clear());
            }
            None => self.pb = Some(PathBuilder::new()),
        }
    }

    fn fill_with(
        &mut self,
        build: impl FnOnce(&mut PathBuilder),
        rgb: [f32; 3],
        alpha: f32,
        ts: Transform,
    ) {
        if alpha <= 0.004 {
            return;
        }
        let mut pb = self.pb.take().unwrap_or_default();
        build(&mut pb);
        match pb.finish() {
            Some(path) => {
                let mut paint = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                paint.set_color(rgba(rgb, alpha));
                self.lines
                    .fill_path(&path, &paint, FillRule::Winding, ts, None);
                self.pb = Some(path.clear());
            }
            None => self.pb = Some(PathBuilder::new()),
        }
    }

    /// Duran öğeleri `self.lines`'a çizer.
    fn draw_static(&mut self, st: &StaticParams, col: [f32; 3], base: Transform) {
        let ring_ts = |k: f32| {
            base.pre_translate(CX, CY)
                .pre_scale(k, k)
                .pre_translate(-CX, -CY)
        };
        let m = st.m;
        // İç halka.
        if st.pi > 0.0 {
            let ts = ring_ts(lerp(0.55, 1.0, st.pi));
            self.stroke_with(
                |pb| pb.push_circle(CX, CY, R_INNER),
                col,
                0.42 * st.pi * m,
                0.8,
                ts,
            );
        }
        // Ölçek halkası: ince çember + tikler (saat yönünde açılır).
        if st.pt > 0.0 {
            let pt = st.pt;
            let ts = ring_ts(lerp(0.78, 1.0, pt));
            self.stroke_with(
                |pb| arc(pb, R_TICK, 0.0, pt * TAU),
                col,
                0.26 * pt * m,
                0.7,
                ts,
            );
            let tn = self.pal.tick_n;
            self.stroke_with(|pb| ticks(pb, pt, tn), col, 0.42 * pt * m, 0.8, ts);
        }
        // Dış yan yaylar: halkaları yan çizgilere bağlayan ince parantezler.
        if st.po > 0.0 {
            let ts = ring_ts(lerp(0.85, 1.0, st.po));
            let half = 34f32.to_radians() * st.po;
            self.stroke_with(
                |pb| {
                    for c in [PI / 2.0, 3.0 * PI / 2.0] {
                        arc(pb, R_TICK + 8.0, c - half, c - 0.16);
                        arc(pb, R_TICK + 8.0, c + 0.16, c + half);
                    }
                },
                col,
                0.5 * st.po * m,
                0.9,
                ts,
            );
        }
        // Yan HUD çizgileri merkezden dışa çizilir.
        let pl = st.pl;
        if pl > 0.0 {
            let x_in_l = CX - LINE_IN;
            let x_in_r = CX + LINE_IN;
            let len = (x_in_l - LINE_OUT_X) * pl;
            self.stroke_with(
                |pb| {
                    pb.move_to(x_in_l, CY);
                    pb.line_to(x_in_l - len, CY);
                    pb.move_to(x_in_r, CY);
                    pb.line_to(x_in_r + len, CY);
                },
                col,
                0.55 * pl * m.max(0.7),
                0.9,
                base,
            );
            // İç uçta kısa dikey işaret.
            self.stroke_with(
                |pb| {
                    for x in [x_in_l, x_in_r] {
                        pb.move_to(x, CY - 3.0);
                        pb.line_to(x, CY + 3.0);
                    }
                },
                col,
                0.6 * pl,
                0.9,
                base,
            );
            // Çizginin altında küçük cetvel (hata metni iki satıra taşabilir: söner).
            let ruler_end = len.min(56.0);
            self.stroke_with(
                |pb| {
                    let mut d = 6.0;
                    let mut k = 0;
                    while d <= ruler_end {
                        let hh = if k % 4 == 0 { 3.5 } else { 1.8 };
                        for x in [x_in_l - d, x_in_r + d] {
                            pb.move_to(x, CY + 2.0);
                            pb.line_to(x, CY + 2.0 + hh);
                        }
                        d += 4.0;
                        k += 1;
                    }
                },
                col,
                0.30 * pl * m * (1.0 - st.error),
                0.7,
                base,
            );
            // Dış uçta köşeli parantez.
            if st.pbk > 0.0 {
                let arm = 5.0 * ease_out(st.pbk);
                let xl = LINE_OUT_X;
                let xr = W - LINE_OUT_X;
                self.stroke_with(
                    |pb| {
                        pb.move_to(xl + arm, CY - 6.0);
                        pb.line_to(xl, CY - 6.0);
                        pb.line_to(xl, CY + 6.0);
                        pb.line_to(xl + arm, CY + 6.0);
                        pb.move_to(xr - arm, CY - 6.0);
                        pb.line_to(xr, CY - 6.0);
                        pb.line_to(xr, CY + 6.0);
                        pb.line_to(xr - arm, CY + 6.0);
                    },
                    col,
                    0.75 * st.pbk,
                    1.0,
                    base,
                );
            }
        }
    }

    /// Kareyi çizer. `out` boyutu `size()` olmalı.
    /// Dönen değer: önceki kareye göre değişen fiziksel sütun aralığı
    /// (`None` = bütün tuval). Pencere yalnız bu bölgeyi güncelleyebilir.
    pub fn render(&mut self, out: &mut Pixmap, f: &HudFrame) -> Option<(u32, u32)> {
        debug_assert_eq!((out.width(), out.height()), (self.w, self.h));
        let s = self.scale;
        let ap = f.appear.clamp(0.0, 1.0);
        let shake_x = (f.t * 72.0).sin() * 3.2 * f.shake;
        let base = Transform::from_scale(s, s).pre_translate(shake_x, 0.0);

        // 1) Zemin.
        let bp = ease_out(local(ap, 0.0, 0.7));
        if bp >= 0.999 && shake_x.abs() < 0.01 {
            out.data_mut().copy_from_slice(self.backdrop.data());
        } else {
            out.fill(Color::TRANSPARENT);
            if bp > 0.0 {
                let sx = lerp(0.35, 1.0, bp);
                let c = CX * s;
                let ts = Transform::from_translate(c + shake_x * s, 0.0)
                    .pre_scale(sx, 1.0)
                    .pre_translate(-c, 0.0);
                let paint = PixmapPaint {
                    opacity: bp,
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                };
                out.draw_pixmap(0, 0, self.backdrop.as_ref(), &paint, ts, None);
            }
        }

        // 2) Çizgi sanatı.
        let col = mix3(self.pal.col, self.pal.err, f.error);
        let hot = mix3(self.pal.hot, self.pal.err_hot, f.error);
        let m = 0.42 + 0.58 * f.activity.clamp(0.0, 1.0);
        let ring_ts = |k: f32| {
            base.pre_translate(CX, CY)
                .pre_scale(k, k)
                .pre_translate(-CX, -CY)
        };
        let avg = f.levels.iter().sum::<f32>() / 16.0;
        let peak = f.levels.iter().cloned().fold(0.0f32, f32::max);
        let voice = (0.55 * avg + 0.45 * peak).clamp(0.0, 1.0);

        // Duran öğeler (iç halka, ölçek halkası, yan yaylar, yan çizgiler):
        // giriş bitip renk/parlaklık sabitlenince bir kez çizilip önbelleğe alınır.
        let st = StaticParams {
            pi: ease_out(local(ap, 0.05, 0.6)),
            pt: ease_out(local(ap, 0.28, 0.6)),
            po: ease_out(local(ap, 0.34, 0.6)),
            pl: ease_out(local(ap, 0.25, 0.62)),
            pbk: local(ap, 0.7, 0.3),
            m,
            error: f.error,
        };
        let settled = st.pi >= 1.0
            && st.pt >= 1.0
            && st.po >= 1.0
            && st.pl >= 1.0
            && st.pbk >= 1.0
            && shake_x == 0.0;
        if settled {
            let key = ((m * 256.0).round() as u32, (f.error * 256.0).round() as u32);
            if self.static_key != Some(key) {
                std::mem::swap(&mut self.lines, &mut self.static_layer);
                self.lines.fill(Color::TRANSPARENT);
                self.draw_static(&st, col, base);
                std::mem::swap(&mut self.lines, &mut self.static_layer);
                self.static_key = Some(key);
            }
            self.lines
                .data_mut()
                .copy_from_slice(self.static_layer.data());
        } else {
            self.lines.fill(Color::TRANSPARENT);
            self.draw_static(&st, col, base);
        }

        // Sessizlik geri sayımı: ölçek halkasının dışında, 12 yönünden saat yönünde azalan ince yay.
        if let Some(rem) = self.countdown
            && rem > 0.002
            && st.pt >= 1.0
        {
            let a0 = -PI / 2.0;
            self.stroke_with(|pb| arc(pb, R_TICK + 4.5, a0, a0 + rem * TAU), hot, 0.9, 1.8, base);
        }

        // Çekirdek.
        let pc = ease_out(local(ap, 0.0, 0.55));
        if pc > 0.0 {
            let breathe = 0.5 + 0.5 * (f.t * 2.4).sin();
            let rc = (5.5 + 7.5 * voice + 0.8 * breathe * (0.4 + f.working)) * lerp(0.2, 1.0, pc);
            let ts = base;
            let layers: [(f32, f32, [f32; 3]); 4] = [
                (2.4, 0.07, col),
                (1.6, 0.16, col),
                (1.0, 0.55, col),
                (0.55, 0.95, hot),
            ];
            for (mul, a, c) in layers {
                let a = a * pc * (0.75 + 0.25 * m);
                self.fill_with(|pb| pb.push_circle(CX, CY, rc * mul), c, a, ts);
            }
            self.stroke_with(
                |pb| pb.push_circle(CX, CY, rc + 3.5),
                col,
                0.28 * pc * m,
                0.7,
                ts,
            );
        }

        // Işınsal spektrum (16 kova, iki yana aynalanmış 56 ışın).
        let pr = ease_out(local(ap, 0.12, 0.6));
        let ray_vis = pr * (1.0 - 0.92 * f.working) * (1.0 - 0.5 * f.loading);
        if ray_vis > 0.004 {
            let levels = f.levels;
            let t = f.t;
            let act = f.activity.clamp(0.0, 1.0);
            let build = |pb: &mut PathBuilder| {
                for i in 0..N_RAYS {
                    let a = (i as f32 + 0.5) / N_RAYS as f32 * TAU;
                    let fold = if a <= PI { a / PI } else { (TAU - a) / PI }; // 0 tepe, 1 dip
                    let pos = (1.0 - fold) * 15.0; // dipte bas, tepede tiz
                    let i0 = pos.floor() as usize;
                    let i1 = (i0 + 1).min(15);
                    let fr = pos - i0 as f32;
                    let lv = lerp(levels[i0], levels[i1], fr);
                    let idle = 0.06 + 0.035 * (t * 1.7 + i as f32 * 0.61).sin() * act;
                    let len = 1.6 + RAY_MAX * lv.max(idle * (0.4 + 0.6 * act)) * pr;
                    let (x0, y0) = polar(R_RAY0, a);
                    let (x1, y1) = polar(R_RAY0 + len, a);
                    pb.move_to(x0, y0);
                    pb.line_to(x1, y1);
                }
            };
            self.stroke_with(build, col, 0.85 * ray_vis * m, 1.35, base);
        }

        // Ters dönen yay parçaları.
        let pa = ease_out(local(ap, 0.16, 0.6));
        if pa > 0.0 {
            let rot = -f.spin * 16f32.to_radians();
            let ts = ring_ts(lerp(0.62, 1.0, pa));
            let reveal = pa;
            let build = |pb: &mut PathBuilder| {
                for j in 0..3 {
                    let b = rot + j as f32 * TAU / 3.0;
                    let long = 62f32.to_radians() * reveal;
                    arc(pb, R_ARC, b, b + long);
                    let sb = b + 78f32.to_radians();
                    arc(pb, R_ARC, sb, sb + 9f32.to_radians() * reveal);
                }
            };
            self.stroke_with(build, col, 0.85 * pa * m, 1.7, ts);
        }

        // Kesikli, yavaş dönen halka.
        let pd = ease_out(local(ap, 0.22, 0.6));
        if pd > 0.0 {
            let rot = f.spin * 10f32.to_radians();
            let ts = ring_ts(lerp(0.7, 1.0, pd));
            let n = self.pal.dash_n;
            let dd = self.pal.dash_deg.to_radians();
            let build = |pb: &mut PathBuilder| {
                for j in 0..n {
                    let frac = j as f32 / n as f32;
                    if frac > pd {
                        break;
                    }
                    let b = rot + frac * TAU;
                    arc(pb, R_DASH, b, b + dd);
                }
            };
            self.stroke_with(build, col, 0.5 * pd * m, 1.1, ts);
        }

        // Yükleme: ölçek halkası ilerleme oranında dolar (belirsizse dönen yay).
        if st.pt > 0.0 && f.loading > 0.01 {
            let pt = st.pt;
            let ts = ring_ts(lerp(0.78, 1.0, pt));
            if let Some(p) = f.progress {
                let lit = p.clamp(0.0, 1.0) * f.loading;
                if lit > 0.0 {
                    let tn = self.pal.tick_n;
                    self.stroke_with(|pb| ticks(pb, pt.min(lit), tn), hot, 0.95 * pt, 1.0, ts);
                    self.stroke_with(
                        |pb| arc(pb, R_TICK + 3.0, 0.0, lit * TAU),
                        col,
                        0.95 * pt,
                        2.2,
                        ts,
                    );
                }
            } else {
                let h = f.t * 3.4;
                self.stroke_with(
                    |pb| arc(pb, R_TICK + 3.0, h, h + 70f32.to_radians()),
                    col,
                    0.9 * pt * f.loading,
                    2.2,
                    ts,
                );
            }
        }

        // İşleniyor: çekirdek etrafında dönen tarama yayı (kuyruklu).
        if f.working > 0.01 {
            let head = f.t * 5.6;
            let segs = 12;
            for j in 0..segs {
                let u = (j + 1) as f32 / segs as f32;
                let a0 = head - 130f32.to_radians() * (1.0 - j as f32 / segs as f32);
                let a1 = a0 + 130f32.to_radians() / segs as f32 + 0.01;
                let alpha = 0.95 * u.powf(1.6) * f.working * pc;
                self.stroke_with(
                    |pb| arc(pb, R_SCAN, a0, a1),
                    if j == segs - 1 { hot } else { col },
                    alpha,
                    2.4,
                    base,
                );
            }
        }

        // 3–4) Parlama + net çizgilerin bindirilmesi.
        let (w, h) = (self.w as usize, self.h as usize);
        let gain = (self.pal.glow * self.density.glow() * 256.0) as u32;
        let gc = [
            (col[0] * 255.0) as u32,
            (col[1] * 255.0) as u32,
            (col[2] * 255.0) as u32,
            255,
        ];
        // Yerleşmiş durumda (veri noktaları yokken) yanlar değişmez: arka plan +
        // duran çizgilerin parlaması + duran çizgiler bir kez bileşik olarak
        // saklanır; her karede yalnız merkez sütunlar yeniden hesaplanır.
        let mut dirty = None;
        let center_only = self.partial && settled && bp >= 0.999;
        let was_center = std::mem::replace(&mut self.last_center, center_only && ap > 0.0);
        if ap > 0.0 && center_only {
            let key = self.static_key;
            // Önbellek yenilenirse yan çizgilerin parlaklığı değişmiş olabilir: yüzey tam kirli.
            let rebuilt = self.comp_key != key;
            if rebuilt {
                let mut comp =
                    std::mem::replace(&mut self.comp_cache, Pixmap::new(1, 1).expect("pixmap"));
                comp.data_mut().copy_from_slice(self.backdrop.data());
                self.make_glow(true);
                glow_composite(
                    comp.data_mut(),
                    self.static_layer.data(),
                    w,
                    h,
                    &self.small,
                    self.sw,
                    self.sh,
                    gain,
                    gc,
                    &mut self.mask,
                    (0, usize::MAX),
                );
                self.comp_cache = comp;
                self.comp_key = key;
            }
            out.data_mut().copy_from_slice(self.comp_cache.data());
            // Merkez bölgeyi zemine döndür, sonra tam parlama + çizgiler.
            // Blok = 4 piksel (16 bayt).
            let half = ((CENTER_HALF * s) / 4.0).ceil() as usize;
            let cb = (CX * s / 4.0) as usize;
            let blocks = (cb.saturating_sub(half), cb + half + 1);
            let (x0, x1) = ((blocks.0 * 16).min(w * 4), (blocks.1 * 16).min(w * 4));
            for y in 0..h {
                let r = y * w * 4;
                out.data_mut()[r + x0..r + x1]
                    .copy_from_slice(&self.backdrop.data()[r + x0..r + x1]);
            }
            self.make_glow(false);
            glow_composite(
                out.data_mut(),
                self.lines.data(),
                w,
                h,
                &self.small,
                self.sw,
                self.sh,
                gain,
                gc,
                &mut self.mask,
                blocks,
            );
            // Önceki kare tam çizildiyse yanlar farklı olabilir: bu kare de tam.
            if was_center && !rebuilt {
                dirty = Some(((x0 / 4) as u32, (x1 / 4) as u32));
            }
        } else if ap > 0.0 {
            self.make_glow(false);
            glow_composite(
                out.data_mut(),
                self.lines.data(),
                w,
                h,
                &self.small,
                self.sw,
                self.sh,
                gain,
                gc,
                &mut self.mask,
                (0, usize::MAX),
            );
        }

        // İşleniyor: yan çizgiler boyunca çekirdeğe akan veri noktaları. Parlamasız,
        // doğrudan sonuca çizilir; yanlar her karede değiştiği için tuval tam kirli.
        if f.working > 0.01 && st.pl > 0.0 {
            dirty = None;
            let full = CX - LINE_IN - LINE_OUT_X;
            let nd = self.density.dots();
            for j in 0..nd {
                let u = (f.t * 0.55 + j as f32 / nd as f32).fract();
                let a = (u * PI).sin() * f.working * st.pl * 0.95;
                if a <= 0.004 {
                    continue;
                }
                let xl = LINE_OUT_X + 4.0 + u * (full - 8.0);
                let xr = W - xl;
                let mut pb = self.pb.take().unwrap_or_default();
                pb.push_circle(xl, CY, 1.4);
                pb.push_circle(xr, CY, 1.4);
                if let Some(path) = pb.finish() {
                    let mut paint = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    paint.set_color(rgba(hot, a));
                    out.fill_path(&path, &paint, FillRule::Winding, base, None);
                    self.pb = Some(path.clear());
                }
            }
        }

        // 5) Yazılar.
        // Girişte yazılar en son belirir; çıkışta ilk söner.
        let ta = if f.exiting {
            ease_out(local(ap, 0.55, 0.45))
        } else {
            local(ap, 0.5, 0.45)
        };
        if ta > 0.0 {
            let tc = mix3(self.pal.text, self.pal.text_err, f.error);
            let rgb = [
                (tc[0] * 255.0) as u8,
                (tc[1] * 255.0) as u8,
                (tc[2] * 255.0) as u8,
            ];
            let off = shake_x * s;
            self.draw_label(out, f.label, rgb, 0.95 * ta, off);
            let th = text_hash(f.label, f.right, f.right_dim, ta, rgb);
            if th != self.text_hash {
                self.text_hash = th;
                dirty = None;
            }
            if !f.right.is_empty() {
                let px = TEXT_PX * s;
                let tr = TEXT_TRACK * s;
                let wdt = self.text.measure(f.right, px, tr);
                let x = (W - TEXT_X) * s - wdt + off;
                let a = if f.right_dim { 0.5 } else { 0.95 };
                self.text
                    .draw(out, f.right, x, TEXT_BASE * s, px, tr, rgb, a * ta);
            }
        }
        dirty
    }

    /// Glif/parlama tamponu: `lines` (veya duran katman) → küçük, bulanık alfa.
    fn make_glow(&mut self, from_static: bool) {
        let (w, h) = (self.w as usize, self.h as usize);
        let src = if from_static {
            self.static_layer.data()
        } else {
            self.lines.data()
        };
        downsample_alpha(
            src,
            w,
            h,
            &mut self.small,
            self.sw,
            self.sh,
            GLOW_DIV as usize,
        );
        let r = ((2.0 * self.scale / GLOW_DIV as f32 * 2.0).round() as usize).max(1);
        box_blur(&mut self.small, self.sw, self.sh, 1, r, &mut self.scratch);
        box_blur(&mut self.small, self.sw, self.sh, 1, r, &mut self.scratch);
    }

    /// Sol etiketi sığdırır: önce tek satır (gerekirse küçülterek), olmazsa
    /// çizginin üstüne ve altına iki satır, en son üç noktayla kısaltma.
    fn draw_label(&mut self, out: &mut Pixmap, label: &str, rgb: [u8; 3], alpha: f32, off: f32) {
        if label.is_empty() {
            return;
        }
        let s = self.scale;
        let avail = (CX - LINE_IN - 8.0 - TEXT_X) * s;
        let x = TEXT_X * s + off;
        for (px, tr) in [(TEXT_PX, TEXT_TRACK), (TEXT_PX, 1.0), (10.5, 0.8)] {
            let (px, tr) = (px * s, tr * s);
            if self.text.measure(label, px, tr) <= avail {
                self.text
                    .draw(out, label, x, TEXT_BASE * s, px, tr, rgb, alpha);
                return;
            }
        }
        // İki satır: ilk satıra sığan en son boşluktan böl.
        let (px, tr) = (10.0 * s, 0.9 * s);
        let mut split = None;
        for (i, ch) in label.char_indices() {
            if ch == ' ' && self.text.measure(&label[..i], px, tr) <= avail {
                split = Some(i);
            }
        }
        let (first, rest) = match split {
            Some(i) => (
                label[..i].trim_end_matches([',', ';', ':']),
                label[i + 1..].trim_start(),
            ),
            None => ("", label),
        };
        let mut base = TEXT_BASE * s;
        if !first.is_empty() {
            self.text.draw(out, first, x, base, px, tr, rgb, alpha);
            base = TEXT_BASE2 * s;
        }
        if self.text.measure(rest, px, tr) <= avail {
            self.text.draw(out, rest, x, base, px, tr, rgb, alpha);
        } else {
            let ell = self.text.measure("…", px, tr) + tr;
            let mut cut = 0;
            for (i, _) in rest.char_indices() {
                if self.text.measure(&rest[..i], px, tr) + ell <= avail {
                    cut = i;
                } else {
                    break;
                }
            }
            // Mümkünse kelime sınırında kes.
            let cut = match rest[..cut].rfind(' ') {
                Some(sp) if sp > cut / 2 => sp,
                _ => cut,
            };
            let head = rest[..cut].trim_end().trim_end_matches([',', ';', ':']);
            self.text.draw(out, head, x, base, px, tr, rgb, alpha);
            let hx = x + self.text.measure(head, px, tr) + tr;
            self.text.draw(out, "…", hx, base, px, tr, rgb, alpha);
        }
    }
}

/// Yatay kapsül (yarıçap = yüksekliğin yarısı).
fn capsule(pb: &mut PathBuilder, x0: f32, y0: f32, x1: f32, y1: f32) {
    let r = (y1 - y0) / 2.0;
    let k = 0.552_284_8 * r;
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    pb.cubic_to(x1, y0 + r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - k, y1, x0, y0 + r + k, x0, y0 + r);
    pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    pb.close();
}

fn rgba(rgb: [f32; 3], a: f32) -> Color {
    Color::from_rgba(rgb[0], rgb[1], rgb[2], a.clamp(0.0, 1.0)).unwrap_or(Color::TRANSPARENT)
}

/// `div`×`div` kutu ortalamasıyla yalnız alfa kanalını küçültür.
fn downsample_alpha(
    src: &[u8],
    w: usize,
    h: usize,
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    div: usize,
) {
    dst.fill(0);
    let mut acc = [0u32; 1024];
    let n = (div * div) as u32;
    for dy in 0..dh {
        let acc = &mut acc[..dw];
        acc.fill(0);
        for yy in dy * div..((dy + 1) * div).min(h) {
            let row = &src[yy * w * 4..(yy + 1) * w * 4];
            for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                acc[x / div] += px[3] as u32;
            }
        }
        for (o, a) in dst[dy * dw..(dy + 1) * dw].iter_mut().zip(acc.iter()) {
            *o = (*a / n).min(255) as u8;
        }
    }
}

/// Küçük, bulanık parlama tamponunu çift doğrusal büyüterek `out`'a ekler
/// (doygun toplama), ardından net çizgileri kaynak-üstü kuralıyla bindirir.
/// Parlamanın erişmediği 4×4 bloklar atlanır.
#[allow(clippy::too_many_arguments)]
fn glow_composite(
    out: &mut [u8],
    lines: &[u8],
    w: usize,
    h: usize,
    small: &[u8],
    sw: usize,
    sh: usize,
    gain: u32,
    color: [u32; 4],
    mask: &mut [u8],
    blocks: (usize, usize),
) {
    let div = GLOW_DIV as usize;
    // İşlenecek 4 piksellik sütun blokları [b0, b1).
    let b0 = blocks.0.min(w.div_ceil(4));
    let b1 = blocks.1.min(w.div_ceil(4)).max(b0);
    let (px0, px1) = (b0 * 16, (b1 * 16).min(w * 4));
    // Maske: 3×3 komşulukta sıfır olmayan küçük piksel var mı?
    for by in 0..sh {
        for bx in 0..sw {
            let mut any = 0u8;
            for yy in by.saturating_sub(1)..(by + 2).min(sh) {
                for xx in bx.saturating_sub(1)..(bx + 2).min(sw) {
                    any |= small[yy * sw + xx];
                }
            }
            mask[by * sw + bx] = any;
        }
    }
    let mut rowv = [0u32; 1024];
    for y in 0..h {
        let uy = ((2 * y + 1) * 128 / div) as i32 - 128;
        let y0 = (uy >> 8).clamp(0, sh as i32 - 1) as usize;
        let y1 = ((uy >> 8) + 1).clamp(0, sh as i32 - 1) as usize;
        let fy = (uy & 255) as u32;
        let mrow = &mask[(y / div).min(sh - 1) * sw..][..sw];
        let row_glow = gain > 0 && mrow.iter().any(|&m| m != 0);
        if row_glow {
            // Dikey ara değer bir kez, satır başına.
            let (r0, r1) = (&small[y0 * sw..][..sw], &small[y1 * sw..][..sw]);
            for ((v, &a), &b) in rowv[..sw].iter_mut().zip(r0).zip(r1) {
                *v = (a as u32 * (256 - fy) + b as u32 * fy) >> 8;
            }
        }
        let orow = &mut out[y * w * 4..][px0..px1];
        let lrow = &lines[y * w * 4..][px0..px1];
        // 4 piksellik bloklar (GLOW_DIV = 4): ağırlıklar sabit, maske blok başına.
        for (c, (ob, lb)) in orow.chunks_mut(16).zip(lrow.chunks(16)).enumerate() {
            let c = c + b0;
            if row_glow && mrow[c.min(sw - 1)] != 0 {
                let l = rowv[c.saturating_sub(1)];
                let m = rowv[c.min(sw - 1)];
                let r = rowv[(c + 1).min(sw - 1)];
                // x = 4c + j → örnek konumu c - 0.375 + j/4
                let vals = [
                    (l * 96 + m * 160) >> 8,
                    (l * 32 + m * 224) >> 8,
                    (m * 224 + r * 32) >> 8,
                    (m * 160 + r * 96) >> 8,
                ];
                for (o, v) in ob.as_chunks_mut::<4>().0.iter_mut().zip(vals) {
                    let v = (v * gain) >> 8;
                    if v > 0 {
                        for k in 0..4 {
                            o[k] = (o[k] as u32 + ((v * color[k]) >> 8)).min(255) as u8;
                        }
                    }
                }
            }
            for (o, l) in ob
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(lb.as_chunks::<4>().0.iter())
            {
                let sa = l[3] as u32;
                if sa > 0 {
                    let inv = 255 - sa;
                    for k in 0..4 {
                        let d = o[k] as u32 * inv + 128;
                        o[k] = (l[k] as u32 + ((d + (d >> 8)) >> 8)).min(255) as u8;
                    }
                }
            }
        }
    }
}

/// Ayrılabilir kutu bulanıklaştırma (yarıçap `r`, `ch` kanal), `tmp` aynı boyutta.
fn box_blur(buf: &mut [u8], w: usize, h: usize, ch: usize, r: usize, tmp: &mut [u8]) {
    let norm = (2 * r + 1) as u32;
    let mut acc = [0u32; 4];
    // Yatay: buf → tmp
    for y in 0..h {
        let row = y * w;
        acc.fill(0);
        for x in 0..=r.min(w - 1) {
            for k in 0..ch {
                acc[k] += buf[(row + x) * ch + k] as u32;
            }
        }
        for x in 0..w {
            let o = (row + x) * ch;
            for k in 0..ch {
                tmp[o + k] = (acc[k] / norm) as u8;
            }
            let add = x + r + 1;
            if add < w {
                for k in 0..ch {
                    acc[k] += buf[(row + add) * ch + k] as u32;
                }
            }
            if x >= r {
                let sub = x - r;
                for k in 0..ch {
                    acc[k] -= buf[(row + sub) * ch + k] as u32;
                }
            }
        }
    }
    // Dikey: tmp → buf
    for x in 0..w {
        acc.fill(0);
        for y in 0..=r.min(h - 1) {
            for k in 0..ch {
                acc[k] += tmp[(y * w + x) * ch + k] as u32;
            }
        }
        for y in 0..h {
            let o = (y * w + x) * ch;
            for k in 0..ch {
                buf[o + k] = (acc[k] / norm) as u8;
            }
            let add = y + r + 1;
            if add < h {
                for k in 0..ch {
                    acc[k] += tmp[(add * w + x) * ch + k] as u32;
                }
            }
            if y >= r {
                let sub = y - r;
                for k in 0..ch {
                    acc[k] -= tmp[(sub * w + x) * ch + k] as u32;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yumusak_cikis_sinirlari() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.3) > 0.6, "{}", ease_out(0.3));
        let mut prev = 0.0;
        for i in 0..=100 {
            let v = ease_out(i as f32 / 100.0);
            assert!(v + 1e-4 >= prev);
            prev = v;
        }
    }

    #[test]
    fn bulaniklik_alfayi_korur() {
        let (w, h) = (16, 8);
        let mut buf = vec![0u8; w * h * 4];
        for px in buf.as_chunks_mut::<4>().0.iter_mut() {
            px.copy_from_slice(&[40, 80, 120, 200]);
        }
        let mut tmp = vec![0u8; buf.len()];
        box_blur(&mut buf, w, h, 4, 2, &mut tmp);
        // Ortadaki pikseller değişmemeli (düzgün alan).
        let i = (4 * w + 8) * 4;
        assert_eq!(&buf[i..i + 4], &[40, 80, 120, 200]);
    }

    #[test]
    fn merkez_kisayolu_tam_cizimle_ayni() {
        let f = HudFrame {
            t: 2.0,
            appear: 1.0,
            exiting: false,
            activity: 1.0,
            working: 0.0,
            loading: 0.0,
            progress: None,
            error: 0.0,
            shake: 0.0,
            spin: 7.0,
            levels: [0.9; 16],
            label: "DİNLİYORUM",
            right: "0:07",
            right_dim: false,
        };
        for scale in [1.0, 1.25, 2.0] {
            let mut a = Renderer::new(scale);
            let mut b = Renderer::new(scale);
            b.partial = false;
            let (w, h) = a.size();
            let mut pa = Pixmap::new(w, h).unwrap();
            let mut pb = Pixmap::new(w, h).unwrap();
            // İki kare: ikincisi önbellekten gelir.
            for _ in 0..2 {
                a.render(&mut pa, &f);
                b.render(&mut pb, &f);
            }
            let max = pa
                .data()
                .iter()
                .zip(pb.data())
                .map(|(x, y)| (*x as i32 - *y as i32).abs())
                .max()
                .unwrap();
            assert!(max <= 2, "ölçek {scale}: en büyük fark {max}");
        }
    }

    #[test]
    fn cizim_tuval_boyutunda_ve_bos_degil() {
        let mut r = Renderer::new(1.0);
        let (w, h) = r.size();
        let mut pm = Pixmap::new(w, h).unwrap();
        let f = HudFrame {
            t: 1.0,
            appear: 1.0,
            exiting: false,
            activity: 1.0,
            working: 0.0,
            loading: 0.0,
            progress: None,
            error: 0.0,
            shake: 0.0,
            spin: 3.0,
            levels: [0.5; 16],
            label: "DİNLİYORUM",
            right: "0:07",
            right_dim: false,
        };
        r.render(&mut pm, &f);
        // Kenarlar tamamen saydam olmalı (parlama kesilmesin).
        let d = pm.data();
        for x in 0..w as usize {
            assert_eq!(d[x * 4 + 3], 0, "üst kenar x={x}");
            assert_eq!(
                d[((h as usize - 1) * w as usize + x) * 4 + 3],
                0,
                "alt kenar x={x}"
            );
        }
        let cx = (w / 2) as usize;
        let cy = (h / 2) as usize;
        assert!(
            d[(cy * w as usize + cx) * 4 + 3] > 200,
            "çekirdek opak olmalı"
        );
    }
}
