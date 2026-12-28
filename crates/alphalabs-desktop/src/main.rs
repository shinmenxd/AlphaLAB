#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::mpsc;

use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

#[tauri::command]
async fn open_brain(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let parsed: tauri::Url = url.parse().map_err(|e| format!("Invalid URL: {e}"))?;
    // Only ever open BRAIN itself in the signed-in window, and read the
    // session cookies in-process from encrypted storage — they are never
    // fetched over the local HTTP API or passed through the frontend.
    if parsed.scheme() != "https" || parsed.host_str() != Some("platform.worldquantbrain.com") {
        return Err("Only platform.worldquantbrain.com can open in the BRAIN window".into());
    }
    if let Some(win) = app.get_webview_window("brain-view") {
        let _ = win.navigate(parsed);
        let _ = win.set_focus();
        return Ok(());
    }

    let cookie_script = alphalabs_server::brain_cookies_for_desktop()
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| {
            let n = serde_json::to_string(&format!(
                "{name}={value}; path=/; domain=.worldquantbrain.com"
            ))
            .unwrap_or_else(|_| "\"\"".to_string());
            format!("document.cookie = {n};")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut builder = WebviewWindowBuilder::new(&app, "brain-view", WebviewUrl::External(parsed))
        .title("WorldQuant BRAIN")
        .inner_size(1240.0, 820.0)
        .min_inner_size(860.0, 600.0)
        .center();
    if !cookie_script.is_empty() {
        builder = builder.initialization_script(&cookie_script);
    }
    builder.build().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn open_persona(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let parsed: tauri::Url = url.parse().map_err(|e| format!("Invalid URL: {e}"))?;
    let host = parsed.host_str().unwrap_or("");
    let trusted = parsed.scheme() == "https"
        && (host == "platform.worldquantbrain.com"
            || host == "api.worldquantbrain.com"
            || host == "withpersona.com"
            || host.ends_with(".withpersona.com"));
    if !trusted {
        return Err("Only WorldQuant BRAIN or Persona verification URLs can open here".into());
    }
    if let Some(win) = app.get_webview_window("persona-view") {
        let _ = win.navigate(parsed);
        let _ = win.set_focus();
        return Ok(());
    }

    let cookie_script = alphalabs_server::brain_cookies_for_desktop()
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| {
            let n = serde_json::to_string(&format!(
                "{name}={value}; path=/; domain=.worldquantbrain.com"
            ))
            .unwrap_or_else(|_| "\"\"".to_string());
            format!("if (location.hostname.endsWith('worldquantbrain.com')) document.cookie = {n};")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut builder = WebviewWindowBuilder::new(&app, "persona-view", WebviewUrl::External(parsed))
        .title("Persona Verification")
        .inner_size(540.0, 780.0)
        .min_inner_size(420.0, 620.0)
        .center();
    #[cfg(windows)]
    {
        builder = builder.additional_browser_args("--use-fake-ui-for-media-stream");
    }
    if !cookie_script.is_empty() {
        builder = builder.initialization_script(&cookie_script);
    }
    builder.build().map_err(|e| e.to_string())?;
    Ok(())
}

fn main() {
    // Apply a staged self-update before anything else starts; when one was
    // installed the new binary has already been relaunched, so exit here.
    if alphalabs_server::apply_pending_update_on_startup() {
        return;
    }
    // Mark this as a launcher-started copy so the server knows it may
    // stage updates and restart itself to apply them.
    // SAFETY: called at startup before any other thread is spawned.
    unsafe { std::env::set_var("ALPHALAB_LAUNCHER", "desktop") };
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![open_brain, open_persona])
        .setup(|app| {
            let (tx, rx) = mpsc::channel::<Result<std::net::SocketAddr, String>>();
            std::thread::Builder::new()
                .name("alphalab-server-runtime".into())
                .spawn(move || {
                    let rt = match tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt,
                        Err(e) => {
                            let _ = tx.send(Err(e.to_string()));
                            return;
                        }
                    };
                    rt.block_on(async move {
                        match alphalabs_server::start_embedded_server().await {
                            Ok(addr) => {
                                let _ = tx.send(Ok(addr));
                                std::future::pending::<()>().await;
                            }
                            Err(e) => {
                                let _ = tx.send(Err(e.to_string()));
                            }
                        }
                    });
                })?;

            let addr = rx
                .recv()
                .map_err(|e| format!("Failed to start local server: {e}"))?
                .map_err(std::io::Error::other)?;
            let url: tauri::Url = format!("http://{addr}").parse()?;

            let mut win = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("AlphaLAB")
                .inner_size(1360.0, 860.0)
                .min_inner_size(960.0, 640.0)
                .center()
                .background_color(tauri::window::Color(0, 0, 0, 255));

            #[cfg(not(target_os = "macos"))]
            {
                win = win.decorations(false);
            }

            win.build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("AlphaLAB desktop runtime error: {e}");
        });
}
