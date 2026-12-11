// Vehicle panel: a window for the virtual vehicle. It sends the same commands as `ecu-ctl`
// to the virtual ECU control sockets. It never talks to the SOVD server.
// All parsing and command building is in `vehicle-panel-core` (tested there).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use vehicle_panel_core as panel;

// The socket calls block (up to 5 s each), so they run on a worker thread, not the UI thread.
async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> panel::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|e| format!("worker failed: {e}"))?
}

#[tauri::command]
async fn panel_snapshot(zone: String) -> Result<panel::ZoneView, String> {
    blocking(move || panel::zone_view(&panel::run_dir(), &zone)).await
}

#[tauri::command]
async fn panel_signal_set(
    zone: String,
    ecu: String,
    signal: String,
    value: f64,
) -> Result<String, String> {
    blocking(move || {
        let line = panel::signal_set_line(&ecu, &signal, value)?;
        panel::command(&panel::socket_path(&panel::run_dir(), &zone)?, &line)
    })
    .await
}

#[tauri::command]
async fn panel_fault_set(
    zone: String,
    ecu: String,
    code: String,
    status: Option<u8>,
) -> Result<String, String> {
    blocking(move || {
        let line = panel::fault_set_line(&ecu, &code, status)?;
        panel::command(&panel::socket_path(&panel::run_dir(), &zone)?, &line)
    })
    .await
}

#[tauri::command]
async fn panel_fault_clear(
    zone: String,
    ecu: String,
    code: Option<String>,
) -> Result<String, String> {
    blocking(move || {
        let line = panel::fault_clear_line(&ecu, code.as_deref())?;
        panel::command(&panel::socket_path(&panel::run_dir(), &zone)?, &line)
    })
    .await
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            panel_snapshot,
            panel_signal_set,
            panel_fault_set,
            panel_fault_clear
        ])
        .run(tauri::generate_context!())
        .expect("error while running the vehicle panel");
}
