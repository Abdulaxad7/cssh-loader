//! The WebSocket to the gateway: calls, replies and terminal bytes.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use cssh_protocol::{
    Call, Failure, Reply, Request, ScreenEvent, ServerMsg, WebEvent, decode_term, encode_term,
};
use futures_channel::oneshot;
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{BinaryType, MessageEvent, WebSocket};

pub enum TermEvent<'a> {
    Data(&'a [u8]),
    Closed,
}

type TermSink = Rc<dyn Fn(TermEvent)>;
type ScreenSink = Rc<dyn Fn(ScreenEvent)>;
type WebSink = Rc<dyn Fn(WebEvent)>;

#[derive(Default)]
struct Link {
    ws: Option<WebSocket>,
    next_id: u32,
    pending: HashMap<u32, oneshot::Sender<Result<Reply, Failure>>>,
    terms: HashMap<u32, TermSink>,
    webs: HashMap<u32, WebSink>,
    screens: HashMap<u32, ScreenSink>,
    on_lost: Option<Rc<dyn Fn(String)>>,
}

thread_local! {
    static LINK: RefCell<Link> = RefCell::default();
}

fn with<T>(f: impl FnOnce(&mut Link) -> T) -> T {
    LINK.with_borrow_mut(f)
}

pub fn on_lost(f: impl Fn(String) + 'static) {
    with(|l| l.on_lost = Some(Rc::new(f)));
}

pub fn listen_term(term: u32, sink: impl Fn(TermEvent) + 'static) {
    with(|l| l.terms.insert(term, Rc::new(sink)));
}

pub fn forget_term(term: u32) {
    with(|l| l.terms.remove(&term));
}

pub fn listen_web(page: u32, sink: impl Fn(WebEvent) + 'static) {
    with(|l| l.webs.insert(page, Rc::new(sink)));
}

pub fn forget_web(page: u32) {
    with(|l| l.webs.remove(&page));
}

pub fn listen_screen(screen: u32, sink: impl Fn(ScreenEvent) + 'static) {
    with(|l| l.screens.insert(screen, Rc::new(sink)));
}

pub fn forget_screen(screen: u32) {
    with(|l| l.screens.remove(&screen));
}

pub fn send_term(term: u32, data: &[u8]) {
    if let Some(ws) = with(|l| l.ws.clone()) {
        let _ = ws.send_with_u8_array(&encode_term(term, data));
    }
}

fn lost(reason: String) {
    let (ws, terms, notify) = with(|l| {
        l.pending.clear(); // Waiting callers see their channel close.
        (
            l.ws.take(),
            l.terms.values().cloned().collect::<Vec<_>>(),
            l.on_lost.clone(),
        )
    });
    if let Some(ws) = ws {
        let _ = ws.close();
        for sink in terms {
            sink(TermEvent::Closed);
        }
        if let Some(notify) = notify {
            notify(reason);
        }
    }
}

fn receive(event: MessageEvent) {
    if let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>() {
        let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
        if let Some((term, data)) = decode_term(&bytes)
            && let Some(sink) = with(|l| l.terms.get(&term).cloned())
        {
            sink(TermEvent::Data(data));
        }
        return;
    }
    let Some(text) = event.data().as_string() else {
        return;
    };
    match serde_json::from_str(&text) {
        Ok(ServerMsg::Reply { id, result }) => {
            if let Some(waiting) = with(|l| l.pending.remove(&id)) {
                let _ = waiting.send(result);
            }
        }
        Ok(ServerMsg::TermClosed { term }) => {
            if let Some(sink) = with(|l| l.terms.get(&term).cloned()) {
                sink(TermEvent::Closed);
            }
        }
        Ok(ServerMsg::Web { page, event }) => {
            if let Some(sink) = with(|l| l.webs.get(&page).cloned()) {
                sink(event);
            }
        }
        Ok(ServerMsg::Screen { screen, event }) => {
            if let Some(sink) = with(|l| l.screens.get(&screen).cloned()) {
                sink(event);
            }
        }
        Ok(ServerMsg::Disconnected { reason }) => lost(reason),
        Err(e) => leptos::logging::error!("unreadable message: {e}"),
    }
}

async fn open() -> Result<WebSocket, Failure> {
    if let Some(ws) = with(|l| l.ws.clone()) {
        return Ok(ws);
    }
    let gone = || Failure::Message("Could not reach the gateway. Is it still running?".into());
    let host = web_sys::window()
        .unwrap()
        .location()
        .host()
        .unwrap_or_default();
    let ws = WebSocket::new(&format!("ws://{host}/ws")).map_err(|_| gone())?;
    ws.set_binary_type(BinaryType::Arraybuffer);
    let (ready, opened) = oneshot::channel::<()>();
    let ready = Rc::new(RefCell::new(Some(ready)));

    let slot = ready.clone();
    let on_open = Closure::<dyn FnMut()>::new(move || {
        if let Some(ready) = slot.take() {
            let _ = ready.send(());
        }
    });
    ws.set_onopen(Some(on_open.into_js_value().unchecked_ref()));
    ws.set_onmessage(Some(
        Closure::<dyn FnMut(MessageEvent)>::new(receive)
            .into_js_value()
            .unchecked_ref(),
    ));
    let this = ws.clone();
    let on_close = Closure::<dyn FnMut()>::new(move || {
        ready.take();
        if with(|l| l.ws.as_ref() == Some(&this)) {
            lost("The gateway stopped".into());
        }
    });
    ws.set_onclose(Some(on_close.into_js_value().unchecked_ref()));

    opened.await.map_err(|_| gone())?;
    with(|l| l.ws = Some(ws.clone()));
    Ok(ws)
}

pub async fn call(call: Call) -> Result<Reply, Failure> {
    let ws = match &call {
        Call::Connect { .. } | Call::Servers | Call::SaveServer(_) | Call::ForgetServer { .. } => {
            open().await?
        }
        _ => with(|l| l.ws.clone()).ok_or_else(|| Failure::Message("Not connected".into()))?,
    };
    let (sender, reply) = oneshot::channel();
    let id = with(|l| {
        l.next_id += 1;
        l.pending.insert(l.next_id, sender);
        l.next_id
    });
    let text = serde_json::to_string(&Request { id, call }).expect("calls always serialise");
    ws.send_with_str(&text)
        .map_err(|_| Failure::Message("Could not send to the gateway".into()))?;
    reply
        .await
        .unwrap_or_else(|_| Err(Failure::Message("The connection was lost".into())))
}

pub fn explain(failure: &Failure) -> String {
    match failure {
        Failure::Message(text) => text.clone(),
        Failure::NoTrash => {
            "This is on another disk than the Trash, so it can only be deleted for good.".into()
        }
        Failure::NoScreen => "This server has no screen for graphical programs.".into(),
        Failure::Exists(names) => format!("Already exists: {}", names.join(", ")),
        Failure::Conflict => "The file changed on the server since you opened it.".into(),
        Failure::UnknownHost(h) => format!("Unknown host key for {}: {}", h.host, h.fingerprint),
        Failure::HostKeyChanged(h) => format!(
            "The identity of {} has changed. Someone may be intercepting the connection, or the \
             server was reinstalled. It now presents {}. If you expected this, remove the \
             old entry with ssh-keygen -R '{0}' and connect again.",
            h.host, h.fingerprint
        ),
    }
}
