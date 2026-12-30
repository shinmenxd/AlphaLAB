#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::mpsc;

use tauri::{
    AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};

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

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open AlphaLAB", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit AlphaLAB", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut tray = TrayIconBuilder::with_id("alphalab")
        .tooltip("AlphaLAB")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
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
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_main_window(app)
        }))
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
                .visible(false)
                .background_color(tauri::window::Color(0, 0, 0, 255));

            if let Some(icon) = app.default_window_icon() {
                win = win.icon(icon.clone())?;
            }

            #[cfg(not(target_os = "macos"))]
            {
                win = win.decorations(false);
            }

            let window = win.build()?;
            match setup_tray(app) {
                Ok(()) => {
                    let main_window = window.clone();
                    window.on_window_event(move |event| {
                        if let WindowEvent::CloseRequested { api, .. } = event
                            && main_window.hide().is_ok()
                        {
                            api.prevent_close();
                        }
                    });
                }
                Err(error) => eprintln!("Could not create the AlphaLAB tray icon: {error}"),
            }
            window.show()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Could not start the AlphaLAB desktop runtime")
        .run(|_app, _event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                show_main_window(_app);
            }
        });
}
