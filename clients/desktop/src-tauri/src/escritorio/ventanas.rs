/* Ventanas: cargan el front del backend, o el error de arranque.
 *
 * [por que] Una app que se abre en blanco no se puede diagnosticar. Si el
 * arranque falla, la ventana principal muestra el error y la ruta del log; el
 * tray y los comandos siguen existiendo, así que la app se cierra con "Salir".
 */

use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

/// Crea las tres ventanas apuntando al backend.
///
/// [por que se crean aquí] La app sirve el front desde su propio backend, y
/// `frontendDist` solo sabe servir archivos empotrados. Con las ventanas
/// creadas en código, el origen es una URL http normal y `/api` y `/uploads`
/// resuelven en el mismo sitio que en producción.
///
/// `sesion` es el token de la cuenta local: se deja en `localStorage` antes de
/// que exista React, y el front lo restaura como cualquier sesión guardada.
pub fn apuntar(
    app: &tauri::App,
    base: &str,
    sesion: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let url = |ruta: &str| -> WebviewUrl {
        WebviewUrl::External(format!("{base}/{ruta}").parse().expect("URL del backend válida"))
    };

    /* [por que] El front sin configurar apunta a `https://kamples.com`: busca
     * `window.__KAMPLES_CONFIG__` y, si no está, usa el dominio de producción.
     * Se inyecta antes de cargar la página para que todas las peticiones vayan
     * al backend empotrado; `location.origin` es el 127.0.0.1:4317 real. */
    let configurar_api = script_arranque(sesion);

    /* [por que la raíz y no `index.html`] El router del front no tiene ruta
     * `/index.html`: renderiza "Pagina no encontrada". En `tauri://localhost`
     * el bundle servía el archivo directamente; desde el backend es una URL
     * más, y hay que pedir `/`, que es la que el router sí conoce. */
    let principal = WebviewWindowBuilder::new(app, "main", url(""))
        .initialization_script(&configurar_api)
        .title(crate::marca::NOMBRE)
        .inner_size(1280.0, 800.0)
        .min_inner_size(900.0, 600.0)
        .center()
        .build()?;
    poner_icono_grande(&principal);
    /* Cerrar la ventana principal la oculta, no la destruye: el tray tiene que
     * poder volver a mostrarla. Para cerrar de verdad está "Salir". */
    let app_handle = app.handle().clone();
    principal.on_window_event(move |evento| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = evento {
            api.prevent_close();
            if let Some(w) = app_handle.get_webview_window("main") {
                let _ = w.hide();
            }
        }
    });

    /* Popup de sincronización: sin decoración, siempre encima y oculta al
     * principio, igual que estaba declarada en `tauri.conf.json`. */
    let sync = WebviewWindowBuilder::new(app, "sync-panel", url("sync.html"))
        .initialization_script(&configurar_api)
        .title(&format!("{} Sync", crate::marca::NOMBRE))
        .inner_size(380.0, 520.0)
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .transparent(true)
        .build()?;
    let handle_sync = app.handle().clone();
    sync.on_window_event(move |evento| {
        if let tauri::WindowEvent::Focused(false) = evento {
            let handle = handle_sync.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(220));
                if let Some(v) = handle.get_webview_window("sync-panel") {
                    if !v.is_focused().unwrap_or(true) {
                        let _ = v.hide();
                    }
                }
            });
        }
    });

    WebviewWindowBuilder::new(app, "config-sync", url("config.html"))
        .initialization_script(&configurar_api)
        .title("Configuración")
        .inner_size(460.0, 500.0)
        .decorations(false)
        .resizable(false)
        .visible(false)
        .build()?;

    Ok(())
}

/// Script que corre antes de la página: API base + sesión de la cuenta local.
///
/// [por que `localStorage` y no el Tauri Store] La ventana principal sirve el
/// SPA compilado, no el bundle de `clients/desktop`: su restauración
/// (`useInicializadorAuth`) lee `localStorage['kamples_auth_token']` y no conoce
/// el Tauri Store. Escribir ahí es exactamente lo que hace un login normal.
/// `localStorage` existe y es persistente antes de que cargue el script.
fn script_arranque(sesion: Option<&str>) -> String {
    let base = "window.__KAMPLES_CONFIG__ = { serverUrl: window.location.origin + '/wp-json' };";
    let Some(token) = sesion else {
        return base.to_string();
    };
    /* El token es base64url y no lleva comillas ni barras invertidas; aun así se
     * escapa por si algún día se cambia el formato: un script roto deja la app en
     * blanco justo cuando debía entrar sola. */
    format!(
        "{base}\ntry {{ localStorage.setItem('kamples_auth_token', \"{}\"); }} catch (e) {{}}",
        token.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

/// Pone en la ventana el icono grande (barra de tareas y Alt+Tab).
///
/// [por que hace falta] Tauri, a través de tao, solo asigna el icono pequeño
/// (`WM_SETICON` + `ICON_SMALL`); el grande lo deja vacío porque no expone la
/// opción `taskbar_icon`. La barra de tareas pide `ICON_BIG`, no lo encuentra y
/// dibuja el icono genérico de Windows. Aquí se carga el icono que
/// `tauri-build` ya incrustó en el `.exe` (id 32512) al tamaño del sistema y se
/// asigna a la ventana. En otros sistemas el bundle ya llega bien.
#[cfg(windows)]
fn poner_icono_grande(ventana: &tauri::WebviewWindow) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, IMAGE_ICON, SM_CXICON, SM_CYICON,
        WM_SETICON,
    };

    /* Id que tauri-build da al icono del `.exe` (constante
     * `WINDOWS_APP_ICON_RESOURCE_ID` de tauri-utils). */
    const ID_ICONO_APP: usize = 32512;

    let Ok(nativa) = ventana.hwnd() else {
        return;
    };
    /* `hwnd()` devuelve el `HWND` del crate `windows` y aquí se usa
     * `windows-sys`; los dos son `*mut c_void`. */
    let manejador: HWND = nativa.0;

    /* `GetSystemMetrics` devuelve 0 si falla; 32 es el tamaño de la barra de
     * tareas a 96 ppp, con el que Windows se queda en ese caso. */
    let lado = |metrica: i32| match unsafe { GetSystemMetrics(metrica) } {
        n if n > 0 => n,
        _ => 32,
    };

    /* Si falla la carga (icono sin incrustar, recurso roto) no se toca nada:
     * la ventana conserva el pequeño y la app sigue usable. */
    let icono = unsafe {
        LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            ID_ICONO_APP as usize as *const u16, // MAKEINTRESOURCE: el id va como puntero
            IMAGE_ICON,
            lado(SM_CXICON),
            lado(SM_CYICON),
            0,
        )
    };
    if icono.is_null() {
        return;
    }

    /* El icono cargado pertenece al proceso y vive hasta que este muere, así
     * que no se libera: Windows no lo copia al asignarlo. */
    unsafe {
        SendMessageW(manejador, WM_SETICON, ICON_BIG as usize, icono as isize);
    }
}

#[cfg(not(windows))]
fn poner_icono_grande(_ventana: &tauri::WebviewWindow) {}

/// Sustituye la ventana principal por una página con el error de arranque.
pub fn mostrar_error(app: &tauri::App, error: &str) -> Result<(), Box<dyn std::error::Error>> {
    let ruta = escritorio_logs();
    let nombre = crate::marca::NOMBRE;
    let html = format!(
        "<!doctype html><html lang=es><meta charset=utf-8>\
         <title>{nombre} no pudo arrancar</title>\
         <body style=\"font-family:Segoe UI,system-ui,sans-serif;background:#14161a;\
         color:#e6e8eb;padding:48px;line-height:1.6\">\
         <h1 style=\"font-size:22px;margin:0 0 16px\">{nombre} no pudo arrancar</h1>\
         <p style=\"margin:0 0 12px\">{}</p>\
         <p style=\"margin:0 0 12px;color:#9aa4b2\">Los detalles están en:<br>\
         <code style=\"color:#e6e8eb\">{}</code></p>\
         <p style=\"margin:24px 0 0;color:#9aa4b2\">Cierra esta ventana desde el icono \
         de {nombre} en la bandeja del sistema y vuelve a abrirla.</p></body></html>",
        escapar(error),
        escapar(&ruta),
    );

    /* Sin ventanas creadas todavía (el arranque falló antes), se usa la
     * principal para no dejar la app sin nada en pantalla. */
    let ventana = match app.get_webview_window("main") {
        Some(v) => v,
        None => WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
            .title(crate::marca::NOMBRE)
            .inner_size(880.0, 560.0)
            .center()
            .build()?,
    };
    ventana.navigate(tauri::Url::parse(&format!(
        "data:text/html;charset=utf-8,{}",
        percent_encoding(&html)
    ))?)?;
    ventana.show().ok();
    ventana.set_focus().ok();
    Ok(())
}

fn escritorio_logs() -> String {
    std::env::var_os("LOCALAPPDATA")
        .map(|p| {
            std::path::PathBuf::from(p)
                .join(super::ajustes::CARPETA_DATOS)
                .join("logs")
                .display()
                .to_string()
        })
        .unwrap_or_else(|| format!("la carpeta de logs de {}", crate::marca::NOMBRE))
}

/// El mensaje puede traer rutas con `&` o `<`; sin esto la página de error se
/// rompe justo cuando más falta hace leerla.
fn escapar(texto: &str) -> String {
    texto
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Codificación pensada para `data:` URLs: todo lo que no sea
/// inofensivo en una URL va escapado. Se hace a mano para no añadir otra
/// dependencia solo por esto.
fn percent_encoding(texto: &str) -> String {
    let mut salida = String::with_capacity(texto.len() * 3);
    for byte in texto.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                salida.push(byte as char);
            }
            _ => salida.push_str(&format!("%{byte:02X}")),
        }
    }
    salida
}
