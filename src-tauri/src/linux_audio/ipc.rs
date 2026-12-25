//! The existing Tauri engine interface backed by the JACK host.
use serde_json::Value;
use std::time::Instant;
use tauri::{
    ipc::{Channel, Request},
    State,
};

use super::{lock, App};
use crate::engine_io::wire::{FeedFrame, InputItem};
use crate::engine_io::{DeviceRequest, DeviceStatus, InputPick, OpenError};
use crate::session_parts::{self, LoadPart, ParkedSnapshot};

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn engine_open(
    state: State<'_, App>,
    request: DeviceRequest,
    force: bool,
) -> Result<DeviceStatus, OpenError> {
    let host = state.host.clone();
    tauri::async_runtime::spawn_blocking(move || host.open(request, force))
        .await
        .map_err(|e| OpenError::Failed(e.to_string()))?
}

#[tauri::command]
pub(crate) async fn engine_close(state: State<'_, App>) -> Result<(), String> {
    let host = state.host.clone();
    blocking(move || {
        host.close();
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn engine_status(state: State<'_, App>) -> Result<Option<DeviceStatus>, String> {
    Ok(state.host.status())
}

#[tauri::command]
pub(crate) async fn engine_set_slot_input_channel(
    state: State<'_, App>,
    slot: usize,
    channel: Option<InputPick>,
) -> Result<(), String> {
    let host = state.host.clone();
    blocking(move || host.set_channel(slot, channel)).await
}

#[tauri::command]
pub(crate) async fn engine_set_share(endpoint: Option<String>) -> Result<(), String> {
    if endpoint.is_none() {
        Ok(())
    } else {
        Err("Share output is unavailable on JACK".into())
    }
}

#[tauri::command]
pub(crate) async fn midi_subscribe(
    state: State<'_, App>,
    origin: f64,
    channel: Channel<Value>,
) -> Result<u64, String> {
    let run = lock(&state.host.core.jack.run);
    Ok(lock(&state.host.core.jack.input.0).subscribe(&state.host, origin, channel, run.device.is_some()))
}

#[tauri::command]
pub(crate) async fn input_send(
    state: State<'_, App>,
    epoch: u64,
    items: Vec<InputItem>,
) -> Result<Option<&'static str>, String> {
    let run = lock(&state.host.core.jack.run);
    let running = run.device.as_ref().is_some_and(|d| d.fault().is_none());
    lock(&state.host.core.jack.input.0).send(&state.host, epoch, items, running)
}

#[tauri::command]
pub(crate) async fn engine_feed(
    state: State<'_, App>,
    channel: Channel<FeedFrame>,
) -> Result<(), String> {
    state
        .feed
        .subscribe(move |frame| channel.send(frame).is_ok());
    Ok(())
}

#[tauri::command]
pub(crate) async fn engine_feed_ack(
    state: State<'_, App>,
    seq: Option<u64>,
) -> Result<bool, String> {
    Ok(state.feed.ack(seq, Instant::now()))
}

#[tauri::command]
pub(crate) async fn engine_snapshot(
    state: State<'_, App>,
    master: bool,
) -> Result<ParkedSnapshot, String> {
    let host = state.host.clone();
    blocking(move || host.snapshot(master).map(session_parts::park_snapshot)).await
}

#[tauri::command]
pub(crate) async fn engine_load_session(
    state: State<'_, App>,
    request: Request<'_>,
) -> Result<Option<u64>, String> {
    let (host, part) = (state.host.clone(), LoadPart::read(&request)?);
    blocking(move || part.arrive(|bytes| host.load_session(bytes))).await
}
