//! Pictures programs send with the Kitty graphics protocol (`kitten icat`, yazi's
//! previews, matplotlib in the terminal). libghostty keeps the images and works
//! out where each one goes; this turns them into GPUI textures and remembers them
//! until they leave the screen.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::RenderImage;
use libghostty_vt::kitty::graphics::ImageFormat;
use libghostty_vt::render::{ImageIterator, ImageLayer, ImageProtocol, Snapshot};
use libghostty_vt::Terminal;

/// Enables PNG images (most programs send PNG). Once, before any terminal exists.
pub fn install_png_decoder() {
    use libghostty_vt::sys;
    let _ = sys::PNG_DECODER.install_with(|| Box::leak(Box::new(sys::RustPngDecoder::new())));
}

/// One image to draw, in the terminal's cell pixels (the cell size it was given).
#[derive(Clone)]
pub struct Placement {
    pub layer: ImageLayer,
    pub z: i32,
    /// The top-left cell, from the viewport's; above or left of it when the image is
    /// partly scrolled off.
    pub col: i32,
    pub row: i32,
    /// From that cell's corner, and the size drawn.
    pub offset: (u32, u32),
    pub size: (u32, u32),
    /// The part of the image shown (x, y, width, height, never empty) and the whole
    /// image's size: the texture is the whole image, cut down where it is drawn.
    pub source: [u32; 4],
    pub image: (u32, u32),
    pub texture: Arc<RenderImage>,
}

/// An image as it was when a texture was made of it.
type TextureKey = (u32, u64);

struct Texture {
    texture: Arc<RenderImage>,
    bytes: usize,
    /// When it was last on screen, in list readings.
    used: u64,
}

/// Textures of pictures that left the screen, kept up to this many bytes for when
/// they come back (scrolled back to); the oldest go first.
const KEEP_OFF_SCREEN: usize = 64 << 20;

pub struct Images {
    iterator: ImageIterator<'static>,
    /// The list's generation when it was last read; None before the first read.
    generation: Option<u64>,
    /// How many times the list was read.
    readings: u64,
    placements: Vec<Placement>,
    textures: HashMap<TextureKey, Texture>,
    /// Textures no longer kept, for the window to let go of.
    stale: Vec<Arc<RenderImage>>,
    /// How many pictures the log last said were on screen.
    logged: usize,
}

impl Images {
    pub fn new() -> Images {
        Images {
            iterator: ImageIterator::new().expect("image iterator"),
            generation: None,
            readings: 0,
            placements: Vec::new(),
            textures: HashMap::new(),
            stale: Vec::new(),
            logged: 0,
        }
    }

    /// What to draw now. Reads the list again only when libghostty says it changed:
    /// on most frames only text changes.
    pub fn update(&mut self, snapshot: &Snapshot<'static, '_>, term: &Terminal<'static, 'static>) -> &[Placement] {
        let generation = snapshot.image_placements_generation().unwrap_or(0);
        if self.generation == Some(generation) {
            return &self.placements;
        }
        self.generation = Some(generation);
        self.readings += 1;
        let now = self.readings;
        self.placements.clear();
        let graphics = term.kitty_graphics().ok();
        if let (true, Some(graphics)) = (generation != 0, &graphics) {
            if let Ok(mut list) = self.iterator.update(snapshot) {
                while let Some(entry) = list.next() {
                    // A protocol a later libghostty adds is skipped, not misdrawn.
                    if entry.protocol().ok() != Some(ImageProtocol::Kitty) {
                        continue;
                    }
                    let (Ok(id), Ok(image_generation)) = (entry.image_id(), entry.image_generation()) else { continue };
                    let key = (id, image_generation);
                    let texture = match self.textures.get_mut(&key) {
                        Some(kept) => kept,
                        None => {
                            let Some(texture) = graphics.image(id).and_then(|image| texture(&image)) else { continue };
                            let bytes = texture.size(0).width.0 as usize * texture.size(0).height.0 as usize * 4;
                            self.textures.entry(key).or_insert(Texture { texture, bytes, used: now })
                        }
                    };
                    texture.used = now;
                    let image = texture.texture.size(0);
                    let image = (image.width.0 as u32, image.height.0 as u32);
                    let Some(source) = source_rect(
                        image,
                        [
                            entry.source_x().unwrap_or(0),
                            entry.source_y().unwrap_or(0),
                            entry.source_width().unwrap_or(0),
                            entry.source_height().unwrap_or(0),
                        ],
                    ) else {
                        continue;
                    };
                    self.placements.push(Placement {
                        layer: entry.layer().unwrap_or(ImageLayer::AboveText),
                        z: entry.z().unwrap_or(0),
                        col: entry.viewport_col().unwrap_or(0),
                        row: entry.viewport_row().unwrap_or(0),
                        offset: (entry.cell_offset_x().unwrap_or(0), entry.cell_offset_y().unwrap_or(0)),
                        size: (entry.pixel_width().unwrap_or(0), entry.pixel_height().unwrap_or(0)),
                        source,
                        image,
                        texture: texture.texture.clone(),
                    });
                }
            }
        }
        // Drawn in this order within each layer.
        self.placements.sort_by_key(|p| p.z);
        if self.placements.len() != self.logged {
            self.logged = self.placements.len();
            crate::log::log!("pictures on screen: {}", self.logged);
        }
        self.forget(now, graphics.as_ref());
        &self.placements
    }

    /// Lets go of textures off screen: those of images deleted or changed since,
    /// then the oldest, until what is kept fits `KEEP_OFF_SCREEN`.
    fn forget(&mut self, now: u64, graphics: Option<&libghostty_vt::kitty::graphics::Graphics<'_>>) {
        let mut off: Vec<(TextureKey, u64, usize)> =
            self.textures.iter().filter(|(_, t)| t.used != now).map(|(k, t)| (*k, t.used, t.bytes)).collect();
        // Newest first: those are kept while they fit.
        off.sort_by_key(|(_, used, _)| std::cmp::Reverse(*used));
        let mut kept = 0;
        for (key, _, bytes) in off {
            let current = graphics.and_then(|g| g.image(key.0)).is_some_and(|_| self.newest(key));
            if current && kept + bytes <= KEEP_OFF_SCREEN {
                kept += bytes;
            } else if let Some(texture) = self.textures.remove(&key) {
                self.stale.push(texture.texture);
            }
        }
    }

    /// Whether no newer texture of the same image is kept (an image sent again under
    /// its number, or an animation's next frame, makes the older one useless).
    fn newest(&self, (id, generation): TextureKey) -> bool {
        !self.textures.keys().any(|&(other, g)| other == id && g > generation)
    }

    /// Textures let go of since the last call.
    pub fn take_stale(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.stale)
    }

    /// Every texture, for a pane that is going away.
    pub fn take_all(&mut self) -> Vec<Arc<RenderImage>> {
        self.placements.clear();
        self.generation = None;
        let mut all = std::mem::take(&mut self.stale);
        all.extend(self.textures.drain().map(|(_, t)| t.texture));
        all
    }

    /// Whether any picture is on screen (an animation off screen needs no frames).
    pub fn showing(&self) -> bool {
        !self.placements.is_empty()
    }

    /// Advances playing animations. The time the next frame is due, in the same
    /// milliseconds as `now_ms`, when one is playing.
    pub fn animate(term: &Terminal<'static, 'static>, now_ms: u64) -> Option<u64> {
        let mut graphics = term.kitty_graphics().ok()?;
        // Nothing was ever sent: no animation either.
        if graphics.generation().ok()? == 0 {
            return None;
        }
        graphics.tick_animation(now_ms).ok().flatten()
    }
}

/// The part of an image a placement shows, inside the image; a zero width or height
/// means up to the image's edge, as in the protocol. None when nothing is left.
fn source_rect((width, height): (u32, u32), [x, y, w, h]: [u32; 4]) -> Option<[u32; 4]> {
    let (x, y) = (x.min(width), y.min(height));
    let (w, h) = (if w == 0 { width - x } else { w.min(width - x) }, if h == 0 { height - y } else { h.min(height - y) });
    (w > 0 && h > 0).then_some([x, y, w, h])
}

/// A whole image as a texture: BGRA, which GPUI draws.
fn texture(image: &libghostty_vt::kitty::graphics::Image<'_>) -> Option<Arc<RenderImage>> {
    let (width, height) = (image.width().ok()?, image.height().ok()?);
    let pixels = image.data().ok()??;
    let channels = match image.format().ok()? {
        ImageFormat::Rgba => 4,
        ImageFormat::Rgb => 3,
        ImageFormat::GrayAlpha => 2,
        ImageFormat::Gray => 1,
        // Decoded before it is stored; never seen here.
        _ => return None,
    };
    let len = width as usize * height as usize * channels;
    if width == 0 || height == 0 || pixels.len() < len {
        return None;
    }
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for px in pixels[..len].chunks_exact(channels) {
        out.extend_from_slice(&match *px {
            [r, g, b, a] => [b, g, r, a],
            [r, g, b] => [b, g, r, 255],
            [l, a] => [l, l, l, a],
            [l] => [l, l, l, 255],
            _ => unreachable!("chunks of 1 to 4"),
        });
    }
    let buffer = image::ImageBuffer::from_raw(width, height, out)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use libghostty_vt::render::RenderState;

    /// A 2x1 picture sent as raw RGB, placed at the cursor: it is listed where the
    /// cursor was, with its pixels turned to BGRA.
    #[test]
    fn images_become_textures() {
        let mut term = Terminal::new(20, 5).unwrap();
        term.resize(20, 5, 8, 16).unwrap();
        term.vt_write(b"\x1b[3;4H");
        // f=24 RGB, s=2 v=1: red then blue. q=2: no reply.
        term.vt_write(b"\x1b_Ga=T,i=1,f=24,s=2,v=1,q=2;/wAAAAD/\x1b\\");
        let mut state = RenderState::new().unwrap();
        let mut images = Images::new();
        let snapshot = state.update(&term).unwrap();
        let placements = images.update(&snapshot, &term).to_vec();
        assert_eq!(placements.len(), 1);
        let p = &placements[0];
        assert_eq!((p.col, p.row), (3, 2));
        assert_eq!(p.texture.as_bytes(0).unwrap(), &[0, 0, 255, 255, 255, 0, 0, 255]);
        drop(snapshot);

        // Shown again in two halves: two placements, one texture, each with its part.
        term.vt_write(b"\x1b[1;1H\x1b_Ga=p,i=1,x=0,w=1,q=2\x1b\\");
        term.vt_write(b"\x1b[1;5H\x1b_Ga=p,i=1,x=1,w=1,q=2\x1b\\");
        let snapshot = state.update(&term).unwrap();
        let placements = images.update(&snapshot, &term).to_vec();
        drop(snapshot);
        let mut parts: Vec<[u32; 4]> = placements.iter().map(|p| p.source).collect();
        parts.sort();
        assert!(parts.contains(&[0, 0, 1, 1]) && parts.contains(&[1, 0, 1, 1]), "{parts:?}");
        assert!(placements.iter().all(|p| Arc::ptr_eq(&p.texture, &placements[0].texture) && p.image == (2, 1)));
        assert_eq!(images.textures.len(), 1);

        // Cleared away: the image is gone, so its texture is handed back to be dropped.
        term.vt_write(b"\x1b_Ga=d,d=I,i=1,q=2\x1b\\");
        let snapshot = state.update(&term).unwrap();
        assert!(images.update(&snapshot, &term).is_empty());
        assert_eq!(images.take_stale().len(), 1);
    }

    #[test]
    fn source_rect_stays_inside_the_image() {
        assert_eq!(source_rect((10, 8), [0, 0, 0, 0]), Some([0, 0, 10, 8]));
        assert_eq!(source_rect((10, 8), [4, 2, 0, 0]), Some([4, 2, 6, 6]));
        assert_eq!(source_rect((10, 8), [4, 2, 100, 3]), Some([4, 2, 6, 3]));
        assert_eq!(source_rect((10, 8), [10, 0, 0, 0]), None);
        assert_eq!(source_rect((10, 8), [99, 99, 5, 5]), None);
    }
}
