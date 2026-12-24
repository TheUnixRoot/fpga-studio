// Almacenamiento del navegador, que puede estar bloqueado, lleno o contener cualquier cosa. `area`:
// 'localStorage' o 'sessionStorage'; se pasa el nombre porque el mero acceso puede lanzar una excepción.

export function read(area, key) {
  try {
    return globalThis[area].getItem(key);
  } catch {
    return null;
  }
}

/** Lo guardado como JSON, o `null` si no hay nada o está dañado. */
export function readJson(area, key) {
  try {
    return JSON.parse(read(area, key));
  } catch {
    return null;
  }
}

/** `value` nulo lo borra. Devuelve `false` si no se ha podido guardar: la aplicación sigue sin persistencia. */
export function write(area, key, value) {
  try {
    if (value === null) globalThis[area].removeItem(key);
    else globalThis[area].setItem(key, value);
    return true;
  } catch {
    return false;
  }
}
