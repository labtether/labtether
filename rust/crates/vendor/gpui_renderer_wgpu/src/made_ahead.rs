//! LabTether: the graphics device, its pipelines and its first pictures, made on a
//! thread of its own before there is a window. The window then only has to be tried with it.
//!
//! Only Vulkan is started here. `WgpuContext::instance` also starts OpenGL, a second driver
//! that GPUI uses only where Vulkan has nothing better. So the device is made ahead only when
//! it is surely the one GPUI would pick itself (`first_choice`). In every other case, and when
//! the window turns out not to fit, nothing here is used and GPUI starts as it always did.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    AtlasKey, AtlasTile, BorderStyle, Bounds, ContentMask, Corners, DevicePixels, Edges, FontId,
    GlyphId, GraphicalEnvironment, MonochromeSprite, PaintedPath, PathBuilder, PlatformAtlas as _,
    PolychromeSprite, Quad, RenderGlyphParams, ScaledPixels, Scene, Shadow, SubpixelSprite,
    TransformationMatrix, Underline, black, point, px, size,
};
use gpui_util::ResultExt as _;

use crate::wgpu_renderer::WgpuRendererCore;
use crate::{CompositorGpuHint, WgpuAtlas, WgpuContext};

/// What the thread is asked and what it answers.
struct Ahead {
    /// Which card the display runs on, asked by the first window. The inner `None`: it doesn't say.
    display: Sender<Option<CompositorGpuHint>>,
    /// The device, or `None` when it can't be made ahead.
    made: Receiver<Option<WgpuContext>>,
}

static AHEAD: Mutex<Option<Ahead>> = Mutex::new(None);

/// Starts making the device. Call it once, before the first window, and only when one will open.
/// Nothing is loaded when no window can open here, or when the person names a card. With
/// `WAYLAND_SOCKET` GPUI still has to take that out of the environment, which drivers read.
pub fn make_ahead() {
    let is_set = |name: &str| std::env::var_os(name).is_some();
    if ["GPUI_DEVICE_ID", "GPUI_HEADLESS", "WAYLAND_SOCKET"]
        .into_iter()
        .any(is_set)
    {
        return;
    }
    let session = GraphicalEnvironment::detect();
    let non_empty = |value: &Option<std::ffi::OsString>| {
        value.as_ref().is_some_and(|value| !value.is_empty())
    };
    let wayland = if non_empty(&session.wayland_display) {
        true
    } else if non_empty(&session.x11_display) {
        false
    } else {
        return;
    };
    let (display, asked) = channel();
    let (tell, made) = channel();
    let work = move || {
        // The way of blending that GPUI's first window draws with: X11 and Wayland
        // desktops that draw the window frame themselves (`zxdg_decoration_manager_v1`)
        // draw opaque; Wayland desktops that leave the frame to the app draw transparent.
        let alpha_mode = if wayland && !wayland_has_server_decorations(&session) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            wgpu::CompositeAlphaMode::Opaque
        };
        // The device keeps it. Without a device it goes when this thread ends.
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            // There is no connection to the display yet: each surface is given its own.
            display: None,
        });
        let context = make(&instance, alpha_mode, || asked.recv().ok().flatten());
        let _ = tell.send(context.clone());
        if let Some(context) = context {
            first_pictures(&context, alpha_mode, false).log_err();
        }
    };
    let started = std::thread::Builder::new()
        .name("graphics".into())
        .spawn(work);
    if started.log_err().is_some() {
        *AHEAD.lock().unwrap_or_else(PoisonError::into_inner) = Some(Ahead { display, made });
    }
}

/// The device made ahead, once. It waits for the thread: making it here would take longer. With
/// two cards the thread has waited for `display`, and makes the device only now.
pub(crate) fn take(display: Option<&CompositorGpuHint>) -> Option<WgpuContext> {
    let ahead = AHEAD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    let _ = ahead.display.send(display.copied());
    let context = ahead.made.recv().ok().flatten()?;
    let card = context.adapter.get_info();
    let fits = fits(&card, display);
    log::info!(
        "The graphics device made beside the start: {} (used: {fits})",
        card.name
    );
    fits.then_some(context)
}

/// GPUI prefers the display's own card.
pub fn fits(card: &wgpu::AdapterInfo, display: Option<&CompositorGpuHint>) -> bool {
    is_software(card) || display.is_none_or(|display| is_card(card, display))
}

fn is_software(card: &wgpu::AdapterInfo) -> bool {
    card.device_type == wgpu::DeviceType::Cpu
}

fn is_card(card: &wgpu::AdapterInfo, display: &CompositorGpuHint) -> bool {
    card.device != 0 && card.vendor == display.vendor_id && card.device == display.device_id
}

fn make(
    instance: &wgpu::Instance,
    alpha_mode: wgpu::CompositeAlphaMode,
    display: impl FnOnce() -> Option<CompositorGpuHint>,
) -> Option<WgpuContext> {
    let mut adapters = gpui::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let cards: Vec<_> = adapters.iter().map(wgpu::Adapter::get_info).collect();
    let chosen = first_choice(&cards, other_drivers(), display)?;
    let context =
        WgpuContext::for_adapter(instance.clone(), adapters.swap_remove(chosen)).log_err()?;
    first_pictures(&context, alpha_mode, true).log_err();
    Some(context)
}

/// The card `WgpuContext::sort_adapters` would put first with OpenGL's cards in the list too,
/// when that is sure from Vulkan's alone.
pub fn first_choice(
    cards: &[wgpu::AdapterInfo],
    other_drivers: bool,
    display: impl FnOnce() -> Option<CompositorGpuHint>,
) -> Option<usize> {
    let real = || (cards.iter().enumerate()).filter(|(_, card)| !is_software(card));
    match real().count() {
        // Software, unless OpenGL may have a real card.
        0 => (!other_drivers && !cards.is_empty()).then_some(0),
        // OpenGL's name for the same card never comes before these two.
        1 => real()
            .find(|(_, card)| {
                matches!(
                    card.device_type,
                    wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
                )
            })
            .map(|(at, _)| at),
        // The display's own.
        _ => {
            let display = display()?;
            let mut own = real().filter(|(_, card)| is_card(card, &display));
            let first = own.next().map(|(at, _)| at);
            if own.next().is_some() { None } else { first }
        }
    }
}

/// Whether the Wayland desktop advertises server-drawn window frames (`zxdg_decoration_manager_v1`),
/// as KDE and Sway do. GNOME does not, so windows stay transparent there.
fn wayland_has_server_decorations(session: &GraphicalEnvironment) -> bool {
    let Some(display) = session.wayland_display.as_deref() else {
        return false;
    };
    let display = PathBuf::from(display);
    let path = if display.is_absolute() {
        display
    } else {
        let Some(runtime) = session
            .xdg_runtime_dir
            .as_deref()
            .filter(|dir| !dir.is_empty())
        else {
            return false;
        };
        PathBuf::from(runtime).join(display)
    };
    let Ok(mut stream) = UnixStream::connect(&path) else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_millis(50);
    let _ = stream.set_write_timeout(Some(Duration::from_millis(50)));
    read_registry_globals(&mut stream, Some(deadline), |stream, rem| {
        let _ = stream.set_read_timeout(Some(rem));
    })
}

/// Speaks `wl_display.get_registry` + `wl_display.sync` on `stream` and reports whether
/// `zxdg_decoration_manager_v1` is among the advertised globals.
pub fn registry_has_server_decorations(stream: &mut (impl Read + Write)) -> bool {
    read_registry_globals(stream, None, |_, _| {})
}

fn read_registry_globals<S: Read + Write>(
    stream: &mut S,
    deadline: Option<Instant>,
    mut set_read_timeout: impl FnMut(&mut S, Duration),
) -> bool {
    const TARGET: &[u8] = b"zxdg_decoration_manager_v1\0";
    // wl_display#1.get_registry(new_id = 2) + wl_display#1.sync(new_id = 3), host endian.
    let request = [
        1_u32,
        (12_u32 << 16) | 1,
        2_u32,
        1_u32,
        (12_u32 << 16) | 0,
        3_u32,
    ];
    let mut bytes = [0_u8; 24];
    for (chunk, word) in bytes.chunks_exact_mut(4).zip(request) {
        chunk.copy_from_slice(&word.to_ne_bytes());
    }
    if stream.write_all(&bytes).is_err() {
        return false;
    }
    let mut header = [0_u8; 8];
    let mut body = Vec::new();
    for _ in 0..512 {
        if let Some(limit) = deadline {
            let Some(remaining) = limit.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            set_read_timeout(stream, remaining);
        }
        if stream.read_exact(&mut header).is_err() {
            return false;
        }
        let object_id = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]);
        let word = u32::from_ne_bytes([header[4], header[5], header[6], header[7]]);
        let opcode = word & 0xffff;
        let size = (word >> 16) as usize;
        if size < 8 || size > 4096 || !size.is_multiple_of(4) {
            return false;
        }
        body.resize(size - 8, 0);
        if stream.read_exact(&mut body).is_err() {
            return false;
        }
        // wl_registry#2.global(name: u32, interface: string, version: u32)
        if object_id == 2 && opcode == 0 && body.len() >= 12 {
            let len = u32::from_ne_bytes([body[4], body[5], body[6], body[7]]) as usize;
            if len == TARGET.len() && body.get(8..8 + TARGET.len()) == Some(TARGET) {
                return true;
            }
        }
        // wl_callback#3.done or wl_display#1.error
        if (object_id == 3 && opcode == 0) || (object_id == 1 && opcode == 0) {
            return false;
        }
    }
    false
}

/// Whether this computer has a card that OpenGL could draw with and Vulkan doesn't list.
/// Every such driver opens one of these.
fn other_drivers() -> bool {
    let named = |folder: &str, start: &str| {
        std::fs::read_dir(folder).is_ok_and(|mut names| {
            names.any(|name| {
                name.is_ok_and(|name| name.file_name().to_string_lossy().starts_with(start))
            })
        })
    };
    named("/dev/dri", "renderD") || named("/dev", "nvidia") || named("/dev", "dxg")
}

/// Draws one of each kind of shape nowhere. Drivers finish a pipeline when it first draws:
/// Mesa's software one compiles its shaders then, about 60 ms in all.
fn first_pictures(
    context: &WgpuContext,
    alpha_mode: wgpu::CompositeAlphaMode,
    needed_first: bool,
) -> anyhow::Result<()> {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
    let atlas = Arc::new(WgpuAtlas::from_context(context));
    let scene = shapes(&atlas, needed_first)?;
    let side = 64;
    let picture = context.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("made_ahead"),
        size: wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = picture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut core = WgpuRendererCore::new(context, atlas, FORMAT, alpha_mode);
    let side = size(DevicePixels(side as i32), DevicePixels(side as i32));
    core.render_frame(&scene, &view, side, wgpu::Color::TRANSPARENT, None)
}

/// The first page has boxes, shadows, letters, icons and posters. The rest comes right after.
fn shapes(atlas: &WgpuAtlas, needed_first: bool) -> anyhow::Result<Scene> {
    let bounds: Bounds<ScaledPixels> = Bounds {
        origin: point(px(8.), px(8.)).scale(1.),
        size: size(px(32.), px(32.)).scale(1.),
    };
    let content_mask = ContentMask { bounds };
    let corners = Corners::all(px(4.).scale(1.));
    let color = black();
    let tile = |letter: u32, is_emoji: bool, subpixel_rendering: bool| {
        let key = AtlasKey::Glyph(RenderGlyphParams {
            font_id: FontId(0),
            glyph_id: GlyphId(letter),
            font_size: px(8.),
            subpixel_variant: point(0, 0),
            scale_factor: 1.,
            is_emoji,
            subpixel_rendering,
            dilation: 0,
        });
        let side = 8;
        let bytes = vec![255; side * side * if is_emoji || subpixel_rendering { 4 } else { 1 }];
        let side = DevicePixels(side as i32);
        let made = atlas.get_or_insert_with(key, &mut || {
            Ok(Some((size(side, side), bytes.clone().into())))
        })?;
        made.ok_or_else(|| anyhow::anyhow!("no room for a letter"))
    };
    let mut scene = Scene::default();
    if needed_first {
        for corner_radii in [Corners::default(), corners] {
            scene.insert_primitive(Quad {
                order: 0,
                border_style: BorderStyle::Solid,
                bounds,
                content_mask,
                background: color.into(),
                border_color: color,
                corner_radii,
                border_widths: Edges::default(),
            });
        }
        scene.insert_primitive(Shadow {
            order: 0,
            blur_radius: px(4.).scale(1.),
            bounds,
            corner_radii: corners,
            content_mask,
            color,
            shape_bounds: bounds,
            shape_corner_radii: corners,
            inset: false.into(),
            pad: 0,
        });
        let tile_of = |subpixel| -> anyhow::Result<AtlasTile> { tile(1, false, subpixel) };
        scene.insert_primitive(MonochromeSprite {
            order: 0,
            animation: Default::default(),
            tile: tile_of(false)?,
            bounds,
            content_mask,
            color,
            transformation: TransformationMatrix::unit(),
        });
        scene.insert_primitive(SubpixelSprite {
            order: 0,
            pad: 0,
            tile: tile_of(true)?,
            bounds,
            content_mask,
            color,
            transformation: TransformationMatrix::unit(),
        });
        scene.insert_primitive(PolychromeSprite {
            order: 0,
            pad: 0,
            tile: tile(1, true, false)?,
            grayscale: false.into(),
            opacity: 1.,
            bounds,
            content_mask,
            corner_radii: corners,
        });
    } else {
        scene.insert_primitive(Underline {
            order: 0,
            pad: 0,
            bounds,
            content_mask,
            color,
            thickness: px(1.).scale(1.),
            wavy: false.into(),
        });
        let mut line = PathBuilder::fill();
        line.move_to(point(px(8.), px(8.)));
        line.line_to(point(px(40.), px(8.)));
        line.line_to(point(px(8.), px(40.)));
        line.close();
        let whole = Bounds::new(point(px(0.), px(0.)), size(px(64.), px(64.)));
        scene.insert_primitive(PaintedPath::new(
            line.build()?,
            1.,
            ContentMask { bounds: whole },
            color.into(),
        ));
    }
    scene.finish();
    Ok(scene)
}
