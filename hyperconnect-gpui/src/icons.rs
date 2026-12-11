use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use gpui::{AssetSource, Image, ImageFormat, Img, SharedString, Styled, Svg, img, px, rgb, svg};

pub const LOGO_PNG: &[u8] = include_bytes!("../../assets/hyperconnect-gpui.png");

pub fn logo(size: f32) -> Img {
    static LOGO: OnceLock<Arc<Image>> = OnceLock::new();
    img(LOGO
        .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_PNG.to_vec())))
        .clone())
    .size(px(size))
    .flex_shrink_0()
}

macro_rules! icons {
    ($($name:literal => $shape:literal),+ $(,)?) => {
        impl AssetSource for Icons {
            fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
                let svg = match path {
                    $($name => concat!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">"#,
                        $shape, "</svg>"
                    ),)+
                    _ => return Ok(None),
                };
                Ok(Some(Cow::Borrowed(svg.as_bytes())))
            }

            fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
                Ok([$($name),+].into_iter().filter(|name| name.starts_with(path)).map(Into::into).collect())
            }
        }
    };
}

pub struct Icons;

icons! {
    "phone.svg" => r#"<rect x="5.5" y="2.5" width="13" height="19" rx="2.5"/><path d="M10 5h4m-4 13h4"/>"#,
    "history.svg" => r#"<path d="M3 4v5h5M3.5 9a9 9 0 1 1-.3 5M12 7v5l3 2"/>"#,
    "clipboard.svg" => r#"<path d="M8 5H6a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-2M8 12h8m-8 4h6"/><rect x="8" y="2" width="8" height="5" rx="1.5"/>"#,
    "settings.svg" => r#"<path d="m10 2-1 3-2 .9-3-.7-2 3.5L4 11v2l-2 2.3 2 3.5 3-.7 2 .9 1 3h4l1-3 2-.9 3 .7 2-3.5L20 13v-2l2-2.3-2-3.5-3 .7-2-.9-1-3z"/><circle cx="12" cy="12" r="3.2"/>"#,
    "upload.svg" => r#"<path d="M12 16V3M7 8l5-5 5 5M6.5 13H4.8A2 2 0 0 0 3 15v4a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-4a2 2 0 0 0-1.8-2h-1.7"/>"#,
    "swap.svg" => r#"<path d="M3 8h17l-4-4M21 16H4l4 4"/>"#,
    "folder.svg" => r#"<path d="M3 19V6a2 2 0 0 1 2-2h5l3 3h6a2 2 0 0 1 2 2v2M3 19l2-8h17l-2 8z"/>"#,
    "chevron.svg" => r#"<path d="m9 5 7 7-7 7"/>"#,
    "account.svg" => r#"<circle cx="12" cy="8" r="3"/><path d="M5.5 20v-2a6.5 6.5 0 0 1 13 0v2"/>"#,
    "minus.svg" => r#"<path d="M5 12h14"/>"#,
    "close.svg" => r#"<path d="m6 6 12 12M18 6 6 18"/>"#,
}

pub fn icon(path: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(path)
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .text_color(rgb(color))
}
