use super::*;
use desktop_core::DiffImages;
use gpui::{ObjectFit, RenderImage, img};
use gpui_component::slider::Slider;
use image::{Frame, ImageReader, Limits, Rgba, RgbaImage};
use std::io::Cursor;

const PIXEL_LIMIT: u64 = 4_000_000;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    TwoUp,
    Swipe,
    Blend,
    Difference,
}

struct Side {
    rgba: RgbaImage,
    render: Arc<RenderImage>,
}

pub(super) struct Pair {
    before: Option<Side>,
    after: Option<Side>,
}

pub(super) struct ImageState {
    mode: Mode,
    pub amount: f32,
    sources: Option<Result<Arc<Pair>, String>>,
    combined: Option<Result<Arc<RenderImage>, String>>,
    task: Option<(Task<()>, CancelToken)>,
}

impl Default for ImageState {
    fn default() -> Self {
        Self {
            mode: Mode::TwoUp,
            amount: 50.,
            sources: None,
            combined: None,
            task: None,
        }
    }
}

impl ImageState {
    pub fn without_sources(&mut self) -> Self {
        if let Some((_, cancel)) = self.task.take() {
            cancel.cancel();
        }
        Self {
            mode: self.mode,
            amount: self.amount,
            ..Default::default()
        }
    }

    pub fn set_sources(&mut self, sources: Option<Result<Arc<Pair>, String>>) {
        *self = Self {
            sources,
            ..self.without_sources()
        };
    }
}

pub(super) fn decode(sources: &DiffImages) -> Result<Arc<Pair>, String> {
    let decode = |bytes: &[u8]| {
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| "The image format is unavailable.".to_owned())?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(3072);
        limits.max_image_height = Some(3072);
        limits.max_alloc = Some(48 * 1024 * 1024);
        reader.limits(limits);
        let rgba = reader
            .decode()
            .map_err(|_| {
                "The image is unsupported, damaged, or exceeds the decode limit.".to_owned()
            })?
            .to_rgba8();
        if u64::from(rgba.width()) * u64::from(rgba.height()) > PIXEL_LIMIT {
            return Err("The image exceeds the preview's pixel limit.".to_owned());
        }
        let render = render(rgba.clone());
        Ok(Side { rgba, render })
    };
    Ok(Arc::new(Pair {
        before: sources.before.as_deref().map(decode).transpose()?,
        after: sources.after.as_deref().map(decode).transpose()?,
    }))
}

fn render(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(rgba)]))
}

pub(super) fn decode_avatar(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    // GitHub's lookup by email ignores the requested size and answers 420px.
    let mut limits = Limits::default();
    limits.max_image_width = Some(512);
    limits.max_image_height = Some(512);
    limits.max_alloc = Some(2 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let image = if image.width() > 64 || image.height() > 64 {
        image.thumbnail(64, 64)
    } else {
        image
    };
    Some(render(image.to_rgba8()))
}

fn composite(
    pair: &Pair,
    mode: Mode,
    amount: f32,
    cancel: &CancelToken,
) -> Result<Arc<RenderImage>, String> {
    let before = pair.before.as_ref().map(|image| &image.rgba);
    let after = pair.after.as_ref().map(|image| &image.rgba);
    let width = before
        .map_or(0, RgbaImage::width)
        .max(after.map_or(0, RgbaImage::width));
    let height = before
        .map_or(0, RgbaImage::height)
        .max(after.map_or(0, RgbaImage::height));
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > PIXEL_LIMIT {
        return Err("The combined image exceeds the preview's pixel limit.".into());
    }
    let amount = amount.clamp(0., 100.) / 100.;
    let mut bitmap = RgbaImage::new(width, height);
    for y in 0..height {
        if cancel.is_cancelled() {
            return Err("Image comparison changed.".into());
        }
        for x in 0..width {
            let pixel = |source: Option<&RgbaImage>| {
                source
                    .and_then(|source| source.get_pixel_checked(x, y))
                    .copied()
                    .unwrap_or(Rgba([0; 4]))
            };
            let a = pixel(before);
            let b = pixel(after);
            let combined = match mode {
                Mode::Swipe => {
                    if (x as f32) < width as f32 * amount {
                        b
                    } else {
                        a
                    }
                }
                Mode::Blend => {
                    let left = f32::from(a[3]) * (1. - amount);
                    let right = f32::from(b[3]) * amount;
                    let alpha = left + right;
                    if alpha == 0. {
                        Rgba([0; 4])
                    } else {
                        let mix = |index: usize| {
                            ((f32::from(a[index]) * left + f32::from(b[index]) * right) / alpha)
                                .round() as u8
                        };
                        Rgba([mix(0), mix(1), mix(2), alpha.round() as u8])
                    }
                }
                Mode::Difference => {
                    let alpha = a[3].max(b[3]);
                    let alpha_delta = a[3].abs_diff(b[3]);
                    let difference = |index: usize| {
                        let a = u16::from(a[index]) * u16::from(a[3]) / 255;
                        let b = u16::from(b[index]) * u16::from(b[3]) / 255;
                        (a.abs_diff(b) as u8).max(alpha_delta)
                    };
                    Rgba([difference(0), difference(1), difference(2), alpha])
                }
                Mode::TwoUp => unreachable!(),
            };
            bitmap.put_pixel(x, y, combined);
        }
    }
    Ok(render(bitmap))
}

impl review::DiffView {
    pub(super) fn compose_image(
        &mut self,
        amount: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let images = &mut self.state.images;
        images.amount = amount;
        if let Some((_, cancel)) = images.task.take() {
            cancel.cancel();
        }
        images.combined = None;
        let mode = images.mode;
        if mode == Mode::TwoUp || self.context.overlay_open {
            cx.notify();
            return;
        }
        let Some(Ok(pair)) = &images.sources else {
            return;
        };
        let pair = Arc::clone(pair);
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let worker =
            cx.background_spawn(async move { composite(&pair, mode, amount, &worker_cancel) });
        let token = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            if !token.is_cancelled() {
                let _ = weak.update_in(cx, |shell, _, cx| {
                    shell.state.images.combined = Some(result);
                    shell.state.images.task.take();
                    cx.notify();
                });
            }
        });
        images.task = Some((task, cancel));
        cx.notify();
    }

    pub(super) fn image_review_view(
        &self,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let images = &self.state.images;
        let pair = match images.sources.as_ref()? {
            Ok(pair) if pair.before.is_some() || pair.after.is_some() => pair,
            Ok(_) => return None,
            Err(message) => {
                return Some(
                    div()
                        .child(status("image-unavailable", message.clone(), true, colors))
                        .into_any_element(),
                );
            }
        };
        let mut controls = div().flex().flex_wrap().gap_1();
        for (id, label, mode) in [
            ("image-two-up", "Two-up", Mode::TwoUp),
            ("image-swipe", "Swipe", Mode::Swipe),
            ("image-blend", "Onion skin", Mode::Blend),
            ("image-difference", "Difference", Mode::Difference),
        ] {
            controls = controls.child(
                button(
                    id,
                    label,
                    active,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        this.state.images.mode = mode;
                        this.compose_image(this.state.images.amount, window, cx);
                    }),
                )
                .aria_toggled(if images.mode == mode {
                    Toggled::True
                } else {
                    Toggled::False
                }),
            );
        }
        let bitmap = |image: Arc<RenderImage>, label: &'static str, index: usize| {
            div()
                .id(("image-surface", index))
                .role(Role::Image)
                .aria_label(label)
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(
                    img(image)
                        .id(("image-pixels", index))
                        .object_fit(ObjectFit::Contain)
                        .size_full(),
                )
        };
        let side = |image: Option<&Side>, label: &'static str, index: usize| {
            div()
                .id(("image-side", index))
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .gap_1()
                .child(text!(label))
                .child(if let Some(side) = image {
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(text!(format!(
                            "{} × {}",
                            side.rgba.width(),
                            side.rgba.height()
                        )))
                        .child(bitmap(Arc::clone(&side.render), label, index))
                        .into_any_element()
                } else {
                    div()
                        .child(text!("No image on this side."))
                        .into_any_element()
                })
        };
        let view = if images.mode == Mode::TwoUp {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .gap_4()
                .child(side(pair.before.as_ref(), "Before", 0))
                .child(side(pair.after.as_ref(), "After", 1))
                .into_any_element()
        } else {
            match &images.combined {
                Some(Ok(image)) => {
                    bitmap(Arc::clone(image), "Combined image", 2).into_any_element()
                }
                Some(Err(error)) => {
                    status("image-comparison-error", error.clone(), true, colors).into_any_element()
                }
                None => status(
                    "image-loading",
                    "Preparing image comparison…",
                    false,
                    colors,
                )
                .into_any_element(),
            }
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .flex_1()
                .min_h_0()
                .child(controls)
                .when(matches!(images.mode, Mode::Swipe | Mode::Blend), |panel| {
                    panel.child(
                        Slider::new(&self.image_amount)
                            .accessibility_label("Image comparison amount")
                            .disabled(!active),
                    )
                })
                .child(view)
                .into_any_element(),
        )
    }
}
