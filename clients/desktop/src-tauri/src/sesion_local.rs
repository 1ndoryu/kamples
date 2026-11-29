/* Cuenta local: la sesión con la que la app abre siempre.
 *
 * [por que existe] La app es de un equipo y una persona. Pedir la contraseña en
 * cada arranque no protege nada (quien tiene la sesión de Windows ya tiene los
 * datos en `%LOCALAPPDATA%`) y el token caduca a las 24 h, así que cada día
 * empezaba en la pantalla de login. Aquí el lanzador se asegura de que existe
 * una cuenta real —fila en `usuarios_ext`, rol admin— y la deja iniciada antes
 * de pintar el front.
 *
 * [por que NO se firma el JWT aquí] Sería una segunda implementación de las
 * claims: si el backend añadiera un campo obligatorio, el token del lanzador
 * dejaría de valer en silencio. Se entra por `/api/auth/login`, el mismo camino
 * que cualquier usuario, y el token lo firma el backend.
 *
 * La contraseña vive en `datos/cuenta-local.txt` (junto a `secretos.txt`), no
 * en el código: permite entrar desde el navegador si alguna vez hace falta y no
 * expone la cuenta en el repositorio.
 */

use crate::escritorio::ajustes::{self, Rutas};
use crate::escritorio::postgres;
use argon2::{
    password_hash::{rand_core::OsRng, SaltString},
    Argon2, PasswordHasher,
};
use std::io::{Read, Write};

/// Nombre de la cuenta. La columna `username` es única, así que identificar por
/// él es estable aunque cambie el email.
pub const USUARIO: &str = "local";

const ARCHIVO_CLAVE: &str = "cuenta-local.txt";

/// Token de sesión para la ventana, con la cuenta ya asegurada en la base.
pub fn token_inicial(r: &Rutas, puerto_pg: u16) -> Result<String, String> {
    let clave = clave_guardada(r)?;
    asegurar_fila(r, puerto_pg, &clave)?;
    match entrar(&clave, ajustes::PUERTO_PREFERIDO) {
        Ok(token) => Ok(token),
        Err(_) => {
            /* [por que se repara aquí] La contraseña puede no ser la del archivo:
             * la usuaria pudo cambiarla desde la interfaz. En vez de quedarse sin
             * sesión, se restablece a la del archivo y se reintenta una vez. */
            restablecer(r, puerto_pg, &clave)?;
            entrar(&clave, ajustes::PUERTO_PREFERIDO)
        }
    }
}

/// Solo login, sin tocar la base: para una segunda ventana enganchada a una
/// instancia que ya está viva (ella ya creó la cuenta al arrancar).
pub fn token_para_instancia_viva(r: &Rutas) -> Result<String, String> {
    entrar(&clave_guardada(r)?, ajustes::PUERTO_PREFERIDO)
}

/// Contraseña de la cuenta local; la crea la primera vez.
///
/// [por que no se regenera] Si cambiara en cada arranque, el hash de la base
/// también tendría que cambiar y la sesión de una ventana abierta dejaría de
/// servir. Se genera una vez y se queda.
fn clave_guardada(r: &Rutas) -> Result<String, String> {
    let archivo = r.datos.join(ARCHIVO_CLAVE);
    if let Ok(texto) = std::fs::read_to_string(&archivo) {
        let clave = texto.trim();
        if !clave.is_empty() {
            return Ok(clave.to_string());
        }
    }
    let clave = aleatorio()?;
    std::fs::write(&archivo, format!("{clave}\n"))
        .map_err(|e| format!("no se pudo guardar la clave de la cuenta local: {e}"))?;
    Ok(clave)
}

/// Crea la fila si falta. Idempotente: en el arranque normal no cambia nada.
fn asegurar_fila(r: &Rutas, puerto_pg: u16, clave: &str) -> Result<(), String> {
    let hash = derivar(clave)?;
    let email = format!("local@{}", crate::marca::IDENTIDAD_SLUG);
    /* [por que DO NOTHING] Si ya existe, la contraseña es la que la usuaria
     * tenga puesta: no se pisa en cada arranque. El rol y el plan sí se
     * corrigen, para que la cuenta sea admin aunque la fila venga de antes. */
    let sql = format!(
        "INSERT INTO usuarios_ext \
           (username, email, nombre_visible, password_hash, plan, rol, estado, verificado, es_seed) \
         VALUES ('{USUARIO}', '{email}', 'Local', '{hash}', 'pro', 'admin', 'activo', TRUE, FALSE) \
         ON CONFLICT (username) DO UPDATE \
           SET plan = 'pro', rol = 'admin', estado = 'activo', verificado = TRUE;"
    );
    postgres::psql(r, puerto_pg, &sql).map(|_| ())
}

/// Devuelve la cuenta a un estado usable con la clave del archivo.
fn restablecer(r: &Rutas, puerto_pg: u16, clave: &str) -> Result<(), String> {
    let hash = derivar(clave)?;
    let sql = format!(
        "UPDATE usuarios_ext SET password_hash = '{hash}', plan = 'pro', rol = 'admin', \
         estado = 'activo', verificado = TRUE WHERE username = '{USUARIO}';"
    );
    postgres::psql(r, puerto_pg, &sql).map(|_| ())
}

/// Hash Argon2id con sal nueva, igual que el registro del backend.
fn derivar(clave: &str) -> Result<String, String> {
    let sal = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(clave.as_bytes(), &sal)
        .map(|h| h.to_string())
        .map_err(|e| format!("no se pudo derivar la clave de la cuenta local: {e}"))
}

/// `POST /api/auth/login` contra el backend ya arrancado y devuelve el token.
fn entrar(clave: &str, puerto: u16) -> Result<String, String> {
    /* Se construye a mano porque la cadena solo lleva un nombre fijo y una clave
     * hexadecimal: nada que escaped JSON pueda romper. */
    let cuerpo = format!("{{\"identifier\":\"{USUARIO}\",\"password\":\"{clave}\"}}");
    let host = format!("127.0.0.1:{puerto}");
    let respuesta = peticion(&host, "/api/auth/login", &cuerpo)?;
    let primera = respuesta.lines().next().unwrap_or("");
    if !primera.contains(" 200") {
        return Err(format!(
            "el login de la cuenta local no fue aceptado ({primera})"
        ));
    }
    let cuerpo = respuesta
        .split_once("\r\n\r\n")
        .map(|(_, c)| c)
        .ok_or("respuesta de login sin cuerpo")?;
    campo_json(cuerpo, "token").ok_or_else(|| "el login no devolvió token".to_string())
}

/// POST mínimo sobre TCP: solo el backend local, y solo para el login.
fn peticion(host: &str, ruta: &str, cuerpo: &str) -> Result<String, String> {
    let mut flujo = std::net::TcpStream::connect(host)
        .map_err(|e| format!("el backend no acepta conexiones en {host}: {e}"))?;
    flujo
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .map_err(|e| format!("no se pudo fijar el tiempo de espera: {e}"))?;
    write!(
        flujo,
        "POST {ruta} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{cuerpo}",
        cuerpo.len()
    )
    .map_err(|e| format!("no se pudo enviar el login: {e}"))?;
    let mut respuesta = String::new();
    flujo
        .read_to_string(&mut respuesta)
        .map_err(|e| format!("no se pudo leer la respuesta del login: {e}"))?;
    Ok(respuesta)
}

/// Valor de un campo de cadena en un objeto JSON plano.
///
/// [por que no un parser] La respuesta es del propio backend y solo interesa un
/// campo; traer `serde_json` no aporta nada aquí, pero sí hay que respetar los
/// escapes: un token es base64url y no lleva comillas, y si las llevara se corta
/// en la primera y el login falla en claro en vez de usarse mal.
fn campo_json(cuerpo: &str, campo: &str) -> Option<String> {
    let marca = format!("\"{campo}\":\"");
    let inicio = cuerpo.find(&marca)? + marca.len();
    let resto = &cuerpo[inicio..];
    let fin = resto.find('"')?;
    Some(resto[..fin].to_string())
}

/// 24 bytes hexadecimales del generador del sistema.
fn aleatorio() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    /* Sin entropía no se crea una cuenta con contraseña adivinable: se falla y
     * el arranque dice por qué, en vez de dejar entrar con una clave débil. */
    getrandom::getrandom(&mut bytes)
        .map_err(|e| format!("el sistema no dio entropía para la cuenta local: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_token_sale_del_json() {
        let cuerpo = r#"{"token":"abc.def.ghi","refresh_token":"r","user":{"id":1}}"#;
        assert_eq!(campo_json(cuerpo, "token").as_deref(), Some("abc.def.ghi"));
        assert_eq!(campo_json(cuerpo, "refresh_token").as_deref(), Some("r"));
        assert_eq!(campo_json(cuerpo, "falta"), None);
    }

    #[test]
    fn la_clave_es_larga_y_distinta() {
        let a = aleatorio().expect("el sistema debe dar entropía");
        /* 24 bytes en hexadecimal; una clave vacía sería el fallo de entropía. */
        assert_eq!(a.len(), 48);
        assert_ne!(Some(a), aleatorio().ok());
    }

    #[test]
    fn el_hash_es_argon2id() {
        let hash = derivar("clave-de-prueba").expect("derivar siempre debe poder");
        assert!(hash.starts_with("$argon2id$"));
    }
}
