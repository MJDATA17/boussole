//! Dessin : Direct2D sur une surface transparente (DirectComposition).
use std::collections::HashMap;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows_numerics::Matrix3x2;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font { Big, Title, Small, Tiny, Label, Center, Seg, Icon, Text }

pub struct Gfx {
    pub ctx: ID2D1DeviceContext, swap: IDXGISwapChain1, brush: ID2D1SolidColorBrush, dw: IDWriteFactory,
    fonts: HashMap<Font, IDWriteTextFormat>, target: Option<ID2D1Bitmap1>, scale: f32, size: (f32, f32), pub bg: Option<D2D1_COLOR_F>,
    keep: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
}

pub fn rgb(c: u32, a: f32) -> D2D1_COLOR_F { D2D1_COLOR_F { r: (c >> 16 & 255) as f32 / 255., g: (c >> 8 & 255) as f32 / 255., b: (c & 255) as f32 / 255., a } }
pub fn rc(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F { D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h } }
const PIX: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

/// La police de MJ DATA voyage dans le programme : rien à installer sur le poste.
fn geist(dw: &IDWriteFactory) -> Result<IDWriteFontCollection> {
    static OURS: [&[u8]; 2] = [include_bytes!("../polices/Geist-Regular.ttf"), include_bytes!("../polices/Geist-SemiBold.ttf")];
    unsafe {
        let f: IDWriteFactory5 = dw.cast()?; let l = f.CreateInMemoryFontFileLoader()?; f.RegisterFontFileLoader(&l)?;
        let set = f.CreateFontSetBuilder()?;
        for b in OURS { set.AddFontFile(&l.CreateInMemoryFontFileReference(&f, b.as_ptr() as _, b.len() as u32, None)?)?; }
        f.CreateFontCollectionFromFontSet(&set.CreateFontSet()?)?.cast()
    }
}

impl Gfx {
    pub fn new(hwnd: HWND) -> Result<Self> {
        unsafe {
            let mut d3d = None;
            let soft = std::env::var_os("BOUSSOLE_LOGICIEL").is_some();   // essai : comme sans aucune carte graphique
            for t in [if soft { D3D_DRIVER_TYPE_WARP } else { D3D_DRIVER_TYPE_HARDWARE }, D3D_DRIVER_TYPE_WARP] {
                if D3D11CreateDevice(None, t, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None).is_ok() { break; }
            }
            let dxgi: IDXGIDevice = d3d.ok_or(Error::from(E_FAIL))?.cast()?;
            let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let ctx = f.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let fac: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 8, Height: 8, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2, Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED, ..Default::default()
            };
            let swap = fac.CreateSwapChainForComposition(&dxgi, &desc, None)?;
            let dc: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let (tg, vis) = (dc.CreateTargetForHwnd(hwnd, true)?, dc.CreateVisual()?);
            vis.SetContent(&swap)?; tg.SetRoot(&vis)?; dc.Commit()?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut col = None; dw.GetSystemFontCollection(&mut col, false)?;
            let col = col.ok_or(Error::from(E_FAIL))?;
            let pick = |names: [&'static str; 2]| -> HSTRING {
                let (mut i, mut ok) = (0, BOOL(0)); let n = HSTRING::from(names[0]);
                if col.FindFamilyName(&n, &mut i, &mut ok).is_ok() && ok.as_bool() { n } else { HSTRING::from(names[1]) }
            };
            let (ui, ic) = (pick(["Segoe UI Variable Text", "Segoe UI"]), pick(["Segoe Fluent Icons", "Segoe MDL2 Assets"]));
            let geist = geist(&dw).ok();   // absente des vieux Windows 10 : on garde Segoe
            let mut fonts = HashMap::new();
            for (k, size, bold) in [(Font::Big, 22., false), (Font::Title, 15., false), (Font::Small, 12.5, false), (Font::Tiny, 12., false), (Font::Label, 12., true), (Font::Center, 12., false), (Font::Seg, 13., true), (Font::Icon, 20., false), (Font::Text, 11.5, false)] {
                let own = geist.as_ref().filter(|_| k != Font::Icon);
                let f = dw.CreateTextFormat(if k == Font::Icon { PCWSTR(ic.as_ptr()) } else if own.is_some() { w!("Geist") } else { PCWSTR(ui.as_ptr()) }, own, if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL }, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("fr-FR"))?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                if k == Font::Center { f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?; f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 15., 12.)?; }
                if k == Font::Text { f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?; f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?; f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 16., 12.5)?; }
                if matches!(k, Font::Center | Font::Seg) { f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?; }
                if k != Font::Big { let e = dw.CreateEllipsisTrimmingSign(&f)?; f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &e)?; }
                fonts.insert(k, f);
            }
            let brush = ctx.CreateSolidColorBrush(&rgb(0, 1.), None)?;
            let mut g = Gfx { ctx, swap, brush, dw, fonts, target: None, scale: 0., size: (0., 0.), bg: None, keep: Some((dc, tg, vis)) };
            g.resize(1., 860., 740.)?;
            Ok(g)
        }
    }

    /// Rend la fenêtre : sans cela Windows refuse d'y attacher une nouvelle surface.
    pub fn release(&mut self) { if let Some((dc, tg, vis)) = self.keep.take() { unsafe { let _ = tg.SetRoot(None); let _ = dc.Commit(); } drop((vis, tg, dc)); } }

    pub fn resize(&mut self, s: f32, w: f32, h: f32) -> Result<()> {
        if (s - self.scale).abs() < 0.001 && self.size == (w, h) && self.target.is_some() { return Ok(()); }
        unsafe {
            self.ctx.SetTarget(None); self.target = None;
            self.swap.ResizeBuffers(2, ((w * s) as u32).max(8), ((h * s) as u32).max(8), DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
            let surf: IDXGISurface = self.swap.GetBuffer(0)?;
            let p = D2D1_BITMAP_PROPERTIES1 { pixelFormat: PIX, dpiX: 96. * s, dpiY: 96. * s, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, ..Default::default() };
            let b = self.ctx.CreateBitmapFromDxgiSurface(&surf, Some(&p))?;
            self.ctx.SetTarget(&b); self.ctx.SetDpi(96. * s, 96. * s);
            self.ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.target = Some(b); self.scale = s; self.size = (w, h);
        }
        Ok(())
    }

    /// alpha global + zoom depuis le haut du panneau
    pub fn begin(&self, alpha: f32, zoom: f32, dy: f32, cx: f32, cy: f32) {
        unsafe {
            self.ctx.BeginDraw();
            self.ctx.Clear(self.bg.as_ref().map(|c| c as *const _));
            self.ctx.SetTransform(&Matrix3x2 { m11: zoom, m12: 0., m21: 0., m22: zoom, m31: cx - cx * zoom, m32: cy - cy * zoom + dy });
            let p = D2D1_LAYER_PARAMETERS1 { contentBounds: rc(0., 0., self.size.0, self.size.1), maskTransform: Matrix3x2 { m11: 1., m12: 0., m21: 0., m22: 1., m31: 0., m32: 0. }, opacity: alpha, ..Default::default() };
            self.ctx.PushLayer(&p, None);
        }
    }
    pub fn end(&self) -> Result<()> {
        unsafe { self.ctx.PopLayer(); self.ctx.EndDraw(None, None)?; self.swap.Present(self.bg.is_none() as u32, DXGI_PRESENT(0)).ok() }
    }

    pub fn round(&self, r: D2D_RECT_F, rad: f32, c: D2D1_COLOR_F) {
        unsafe { self.brush.SetColor(&c); self.ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, &self.brush); }
    }
    pub fn text(&self, s: &str, f: Font, r: D2D_RECT_F, c: D2D1_COLOR_F) {
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe { self.brush.SetColor(&c); self.ctx.DrawText(&u, &self.fonts[&f], &r, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL); }
    }
    pub fn width(&self, s: &str, f: Font) -> f32 {
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe { let mut m = DWRITE_TEXT_METRICS::default(); if let Ok(l) = self.dw.CreateTextLayout(&u, &self.fonts[&f], 1e5, 100.) { let _ = l.GetMetrics(&mut m); } m.widthIncludingTrailingWhitespace }
    }
    pub fn clip<R>(&self, r: D2D_RECT_F, f: impl FnOnce() -> R) -> R {
        unsafe { self.ctx.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE); let x = f(); self.ctx.PopAxisAlignedClip(); x }
    }
    pub fn bitmap(&self, w: u32, h: u32, px: &[u8]) -> Result<ID2D1Bitmap1> {
        if px.len() < (w * h * 4) as usize { return Err(E_INVALIDARG.into()); }
        unsafe { self.ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as _), w * 4, &D2D1_BITMAP_PROPERTIES1 { pixelFormat: PIX, dpiX: 96., dpiY: 96., ..Default::default() }) }
    }
    /// Image à coins arrondis.
    pub fn card(&self, b: &ID2D1Bitmap1, r: D2D_RECT_F, rad: f32, a: f32) {
        unsafe {
            let s = b.GetSize(); let (kx, ky) = ((r.right - r.left) / s.width.max(1.), (r.bottom - r.top) / s.height.max(1.));
            let Ok(br) = self.ctx.CreateBitmapBrush(b, Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 { interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR, ..Default::default() }), Some(&D2D1_BRUSH_PROPERTIES { opacity: a, transform: Matrix3x2 { m11: kx, m12: 0., m21: 0., m22: ky, m31: r.left, m32: r.top } })) else { return };
            self.ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, &br);
        }
    }
    pub fn image(&self, b: &ID2D1Bitmap1, r: D2D_RECT_F, a: f32) { unsafe { self.ctx.DrawBitmap(b, Some(&r), a, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None); } }

    /// Pour les essais : la barre seule en .bmp, sans le reste de l'écran.
    pub fn shot(&self, file: &str) -> Result<()> {
        unsafe {
            let t = self.target.as_ref().ok_or(Error::from(E_FAIL))?; let sz = t.GetPixelSize();
            let b = self.ctx.CreateBitmap(sz, None, 0, &D2D1_BITMAP_PROPERTIES1 { pixelFormat: PIX, dpiX: 96., dpiY: 96., bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, ..Default::default() })?;
            b.CopyFromBitmap(None, t, None)?;
            let m = b.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut o = Vec::new(); let size = 54 + sz.width * sz.height * 4;
            o.extend(b"BM"); for v in [size, 0, 54, 40, sz.width, (sz.height as i32).wrapping_neg() as u32, 32 << 16 | 1, 0, 0, 0, 0, 0, 0] { o.extend(v.to_le_bytes()); }
            for y in 0..sz.height { o.extend(std::slice::from_raw_parts(m.bits.add((y * m.pitch) as usize), sz.width as usize * 4)); }
            b.Unmap()?; std::fs::write(file, o).map_err(|_| Error::from(E_FAIL))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    /// Pilote mis à jour : on doit pouvoir tout refaire sur la même fenêtre (jamais affichée ici).
    #[test] fn se_refait_sur_la_meme_fenetre() {
        unsafe {
            let h = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 100, 100, None, None, None, None).unwrap();
            let mut g = Gfx::new(h).unwrap();
            assert!(Gfx::new(h).is_err(), "Windows accepte deux surfaces : la précaution serait inutile");
            for _ in 0..3 { g.release(); g = Gfx::new(h).unwrap(); g.begin(1., 1., 0., 0., 0.); g.end().unwrap(); }
            let _ = DestroyWindow(h);
        }
    }
}
