//! Shows pictures, PDFs, sound and video from the server.

use cssh_protocol::{Call, Reply};
use leptos::{html, prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::{
    desk::{App, Desk, Tab, Win},
    files::{download, file_url, join, leaf, parent},
    input, rpc,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Media {
    Image,
    Pdf,
    Audio,
    Video,
}

/// The whole file is held in the browser's memory.
pub const MAX_BYTES: u64 = 200 * 1024 * 1024;

pub fn media(name: &str) -> Option<(Media, &'static str)> {
    let (_, ending) = name.rsplit_once('.')?;
    Some(match ending.to_ascii_lowercase().as_str() {
        "png" => (Media::Image, "image/png"),
        "jpg" | "jpeg" => (Media::Image, "image/jpeg"),
        "gif" => (Media::Image, "image/gif"),
        "webp" => (Media::Image, "image/webp"),
        "avif" => (Media::Image, "image/avif"),
        "bmp" => (Media::Image, "image/bmp"),
        "ico" => (Media::Image, "image/x-icon"),
        "svg" => (Media::Image, "image/svg+xml"),
        "pdf" => (Media::Pdf, "application/pdf"),
        "mp3" => (Media::Audio, "audio/mpeg"),
        "wav" => (Media::Audio, "audio/wav"),
        "ogg" | "oga" => (Media::Audio, "audio/ogg"),
        "flac" => (Media::Audio, "audio/flac"),
        "m4a" => (Media::Audio, "audio/mp4"),
        "mp4" | "m4v" | "mov" => (Media::Video, "video/mp4"),
        "webm" => (Media::Video, "video/webm"),
        _ => return None,
    })
}

/// The type comes from our list, never from the server: a page from there
/// must not run with the desktop's rights.
async fn fetch(url: &str, mime: &str) -> Result<String, String> {
    let broken = |_: JsValue| "The transfer was interrupted".to_owned();
    let response: web_sys::Response = JsFuture::from(input::window().fetch_with_str(url))
        .await
        .map_err(broken)?
        .unchecked_into();
    if !response.ok() {
        let text = JsFuture::from(response.text().map_err(broken)?)
            .await
            .map_err(broken)?;
        return Err(text.as_string().unwrap_or_default());
    }
    let blob: web_sys::Blob = JsFuture::from(response.blob().map_err(broken)?)
        .await
        .map_err(broken)?
        .unchecked_into();
    let typed = blob
        .slice_with_f64_and_f64_and_content_type(0.0, blob.size(), mime)
        .map_err(broken)?;
    web_sys::Url::create_object_url_with_blob(&typed).map_err(broken)
}

#[component]
pub fn Viewer(desk: Desk, win: Win, tab: Tab, path: String) -> impl IntoView {
    let path = RwSignal::new(path);
    let shown = RwSignal::new(None::<Result<(Media, String), String>>);
    let siblings = RwSignal::new(Vec::<String>::new());
    // None fits the window.
    let zoom = RwSignal::new(None::<f64>);
    let turn = RwSignal::new(0i32);
    let turn_no = StoredValue::new(0u32);
    let area = NodeRef::<html::Div>::new();
    let picture = NodeRef::<html::Img>::new();
    let release = move || {
        if let Some(Some(Ok((_, url)))) = shown.try_get_untracked() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
    };
    on_cleanup(release);

    let load = move || {
        let at = path.get_untracked();
        release();
        shown.set(None);
        zoom.set(None);
        turn.set(0);
        turn_no.update_value(|n| *n += 1);
        let mine = turn_no.get_value();
        tab.title.set(leaf(&at).to_owned());
        tab.app.set_value(App::Viewer(at.clone()));
        let Some((kind, mime)) = media(&at) else {
            return;
        };
        spawn_local(async move {
            let result = fetch(&file_url(&desk.session(), &at), mime).await;
            if turn_no.try_get_value() == Some(mine) {
                shown.set(Some(result.map(|url| (kind, url))));
            } else if let Ok(url) = result {
                let _ = web_sys::Url::revoke_object_url(&url);
            }
        });
    };
    load();
    if media(&path.get_untracked()).is_some_and(|(k, _)| k == Media::Image) {
        spawn_local(async move {
            let folder = parent(&path.get_untracked());
            if let Ok(Reply::Dir { entries, .. }) = rpc::call(Call::ListDir {
                path: folder.clone(),
            })
            .await
            {
                let picture = |name: &str| media(name).is_some_and(|(k, _)| k == Media::Image);
                let names = entries
                    .iter()
                    .filter(|e| !e.is_dir && e.size <= MAX_BYTES && picture(&e.name));
                siblings.try_set(names.map(|e| join(&folder, &e.name)).collect());
            }
        });
    }
    let step = move |forward: bool| {
        let next = siblings.with_untracked(|s| {
            let at = s.iter().position(|p| *p == path.get_untracked())?;
            s.get(if forward { at + 1 } else { at.checked_sub(1)? })
                .cloned()
        });
        if let Some(next) = next {
            path.set(next);
            load();
        }
    };
    let scale = move |by: f64| {
        let Some(picture) = picture.get_untracked() else {
            return;
        };
        let now = zoom.get_untracked().unwrap_or_else(|| {
            f64::from(picture.client_width()) / f64::from(picture.natural_width().max(1))
        });
        zoom.set(Some((now * by).clamp(0.05, 16.0)));
    };
    desk.on_front(win, tab, move || {
        if let Some(area) = area.get_untracked() {
            let _ = area.focus();
        }
    });
    let is_image = move || shown.with(|s| matches!(s, Some(Ok((Media::Image, _)))));
    let body = move || match shown.get() {
        None => view! { <p class="pad hint">"Opening…"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="pad error">{e}</p> }.into_any(),
        Some(Ok((Media::Image, url))) => {
            let style = move || {
                let size = match zoom.get() {
                    Some(z) => {
                        let natural = picture.get().map_or(0, |p| p.natural_width());
                        format!(
                            "width:{}px;max-width:none;max-height:none;",
                            f64::from(natural) * z
                        )
                    }
                    None => String::new(),
                };
                format!("{size}transform:rotate({}deg)", turn.get() * 90)
            };
            view! {
                <img
                    node_ref=picture
                    src=url
                    alt=move || leaf(&path.get()).to_owned()
                    style=style
                    on:error=move |_| shown.set(Some(Err("This picture is damaged, or your browser cannot show this kind.".into())))
                />
            }
                .into_any()
        }
        Some(Ok((Media::Pdf, url))) => {
            view! { <iframe title="Document" src=url></iframe> }.into_any()
        }
        Some(Ok((Media::Audio, url))) => view! { <audio controls src=url></audio> }.into_any(),
        Some(Ok((Media::Video, url))) => view! { <video controls src=url></video> }.into_any(),
    };
    view! {
        <div class="app web">
            <div class="toolbar">
                <Show when=is_image>
                    <button aria-label="Previous" on:click=move |_| step(false)>"‹"</button>
                    <button aria-label="Next" on:click=move |_| step(true)>"›"</button>
                    <button aria-label="Zoom out" on:click=move |_| scale(0.8)>"−"</button>
                    <button aria-label="Zoom in" on:click=move |_| scale(1.25)>"+"</button>
                    <button on:click=move |_| zoom.set(None)>"Fit"</button>
                    <button on:click=move |_| zoom.set(Some(1.0))>"100%"</button>
                    <button on:click=move |_| turn.update(|t| *t += 1)>"Rotate"</button>
                </Show>
                <span class="grow"></span>
                <button on:click=move |_| {
                    let at = path.get_untracked();
                    download(&desk.session(), &at);
                }>"Download"</button>
            </div>
            <div
                class="stage"
                tabindex="-1"
                node_ref=area
                on:keydown=move |ev| {
                    match ev.key().as_str() {
                        _ if ev.ctrl_key() || ev.meta_key() || ev.alt_key() => return,
                        "ArrowLeft" => step(false),
                        "ArrowRight" => step(true),
                        "+" | "=" => scale(1.25),
                        "-" => scale(0.8),
                        "0" => zoom.set(None),
                        _ => return,
                    }
                    ev.prevent_default();
                }
            >
                {body}
            </div>
            <div class="shield" class:hidden=move || desk.focused.get() == Some(win.id)></div>
        </div>
    }
}
