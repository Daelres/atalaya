pub mod bridge;

use std::sync::Arc;

use atalaya_core::config::Settings;
use atalaya_core::paths::Paths;
use atalaya_core::protocol::Event;
use bridge::Bridge;
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{State, Url};

#[derive(Debug, Serialize)]
struct Failure {
    code: String,
    message: String,
}

impl From<atalaya_core::Error> for Failure {
    fn from(error: atalaya_core::Error) -> Self {
        Failure {
            code: error.code().to_string(),
            message: error.to_string(),
        }
    }
}

type Shared<'a> = State<'a, Arc<Bridge>>;

/// Runs blocking work away from the interface thread.
async fn blocking<T: Send + 'static>(
    bridge: Shared<'_>,
    work: impl FnOnce(&Bridge) -> atalaya_core::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    let bridge = bridge.inner().clone();
    tauri::async_runtime::spawn_blocking(move || work(&bridge).map_err(Failure::from))
        .await
        .map_err(|e| Failure {
            code: "internal".into(),
            message: e.to_string(),
        })?
}

#[tauri::command]
async fn api(bridge: Shared<'_>, request: Value) -> Result<Value, Failure> {
    blocking(bridge, move |b| b.api(request)).await
}

#[tauri::command]
async fn settings_get(bridge: Shared<'_>) -> Result<Settings, Failure> {
    blocking(bridge, Bridge::settings).await
}

#[tauri::command]
async fn settings_save(bridge: Shared<'_>, settings: Settings) -> Result<(), Failure> {
    blocking(bridge, move |b| b.save_settings(settings)).await
}

#[tauri::command]
async fn attach(bridge: Shared<'_>, tab: i64, on_event: Channel<Event>) -> Result<u64, Failure> {
    blocking(bridge, move |b| {
        b.attach(tab, move |event| on_event.send(event).is_ok())
    })
    .await
}

#[tauri::command]
fn detach(bridge: Shared<'_>, viewer: u64) {
    bridge.detach(viewer);
}

/// The window only ever shows the bundled pages.
fn is_local(url: &Url) -> bool {
    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let bridge = Arc::new(Bridge::new(Paths::from_env()?));
    tauri::Builder::default()
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("local-only")
                .on_navigation(|_, url| is_local(url))
                .build(),
        )
        .manage(bridge)
        .invoke_handler(tauri::generate_handler![
            api,
            settings_get,
            settings_save,
            attach,
            detach
        ])
        .run(tauri::generate_context!())?;
    Ok(())
}
