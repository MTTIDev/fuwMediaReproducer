# LumenView

Visor nativo de imágenes y vídeos escrito en **Rust puro** (`eframe`/`egui` + `ffmpeg`/`ffprobe` locales + `rodio`), diseñado para explorar carpetas grandes (1.000+ archivos) de forma fluida y **100 % privada**.

## Privacidad garantizada (0 % red)

- **Cero dependencias de red**: puedes comprobar directamente en [`Cargo.toml`](Cargo.toml) que no existe ningún crate HTTP/red (`reqwest`, `hyper`, `ureq`, etc.).
- **Sin telemetría ni persistencia oculta**: todo el decodificado, generación de miniaturas, lectura EXIF y reproducción multimedia ocurre localmente en tu equipo.
- **Limpieza garantizada**: cualquier proceso auxiliar local de `ffmpeg` / `ffprobe` se lanza en Windows con `CREATE_NO_WINDOW` (sin ventanas de consola emergentes) y se cierra automáticamente al cambiar de archivo o salir de la app.

## Características principales

- **Navegación rápida en carpetas grandes**: flechas izquierda/derecha sobre el visor, tira inferior de miniaturas virtualizada (`T`), cuadrícula de galería virtualizada (`G`) y salto rápido por índice (`#N` o deslizador) para carpetas con miles de archivos.
- **Reproducción de vídeo con audio sincronizado**: barra de progreso con *seek*, `-5s / +5s`, avance fotograma a fotograma en pausa, velocidad (`0.5x`, `1x`, `1.5x`, `2x`), bucle (`L`), volumen y silencio (`M`).
- **Zoom, paneo y rotación unificados** (tanto en fotos como en vídeos): rueda del ratón centrada en el cursor, arrastre con clic izquierdo, doble clic para alternar `Ajustar` ↔ `200 %`, zoom `+`/`-`, `1:1` tamaño real y rotación `90°` sin modificar los archivos en disco.
- **Formatos soportados**:
  - **Imágenes**: `jpg`, `jpeg`, `png`, `gif` (animado), `webp` (estático y animado), `bmp`, `ico`, `tif`, `tiff`, `tga`, `qoi`, `ppm`, `pgm`, `pbm`, además de `avif`, `heic`, `heif`, `jxl` vía `ffmpeg` local.
  - **Vídeos**: `mp4`, `mkv`, `webm`, `mov`, `avi`, `wmv`, `flv`, `m4v`, `mpg`, `mpeg`, `ts`, `3gp`, `ogv`.
- **Ordenación, filtrado y búsqueda**: orden natural (`img2` antes que `img10`), fecha, tamaño o extensión; filtro por Todos / Imágenes / Vídeos; búsqueda instantánea y escaneo opcional en subcarpetas.
- **Utilidades prácticas**: panel de detalles y metadatos EXIF (`I`), copia de ruta / abrir en el Explorador, presentación automática (`S`), envío seguro a la Papelera de reciclaje (`Supr`), pantalla completa (`F` / `F11`) y arrastrar y soltar carpetas o archivos sobre la ventana.

## Requisitos y compilación

- **Rust** (`stable-x86_64-pc-windows-msvc` en Windows) con Visual Studio Build Tools.
- **FFmpeg y FFprobe** disponibles en el `PATH` del sistema para reproducción de vídeo, miniaturas de vídeo y formatos de imagen extra (`HEIC`/`AVIF`/`JXL`). Si no están presentes, el visor de imágenes sigue funcionando al 100 %.

```powershell
# Compilar en modo release
cargo build --release

# Ejecutar pruebas
cargo test

# Abrir una carpeta o archivo directamente desde terminal
.\target\release\lumenview.exe "C:\ruta\a\tu\carpeta"
```

## Establecer como aplicación predeterminada en Windows

Para instalar `lumenview.exe` en `%LOCALAPPDATA%\LumenView` y registrarlo en Windows 11 para todos los formatos de imagen y vídeo compatibles (y abrir directamente la página de aplicaciones predeterminadas de Windows):

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\register-windows-default.ps1
```

Si en algún momento quieres revertir el registro:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\unregister-windows-default.ps1
```

## Atajos de teclado

| Atajo | Acción |
| --- | --- |
| `←` / `→` o `A` / `D` | Archivo anterior / siguiente |
| `Inicio` / `Fin` | Ir al primer / último archivo |
| `Ctrl + G` | Enfocar caja de salto rápido (`#N`) |
| `Rueda ratón` | Zoom centrado en el cursor |
| `Arrastrar` / `Doble clic` | Mover vista / Alternar Ajustar ↔ 200 % |
| `+` / `-` | Acercar / alejar zoom |
| `0` / `1` | Ajustar a ventana / Píxeles exactos `1:1` |
| `N` | Alternar filtro Lanczos-3 lineal / Píxeles exactos |
| `R` / `Shift + R` | Rotar vista 90° derecha / izquierda |
| `Espacio` | Reproducir/pausar vídeo (o siguiente foto) |
| `,` / `.` | Fotograma anterior / siguiente (en pausa) |
| `M` / `L` | Silenciar / Repetir vídeo en bucle |
| `G` | Alternar Visor / Cuadrícula de galería |
| `T` | Mostrar / ocultar tira de miniaturas |
| `I` | Mostrar / ocultar panel de información y EXIF |
| `S` | Iniciar / detener presentación automática |
| `F` o `F11` | Pantalla completa |
| `Supr` | Mover archivo actual a la Papelera |
| `?` o `H` | Mostrar ventana de ayuda |
| `Esc` | Cerrar modal o salir de pantalla completa |

## Licencia

Distribuido bajo licencia [MIT](LICENSE).
