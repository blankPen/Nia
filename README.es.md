# Nia

Controla tus agentes de programación (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) de forma local por defecto, con sincronización opcional entre varios dispositivos.

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | Español*

![App de escritorio de Nia](docs/media/readme/app-screenshot.jpg)

## App de escritorio

Descarga la última versión para tu plataforma desde [GitHub Releases](https://github.com/blankPen/Nia/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `nia-<version>-macos-arm64.dmg`
- **Windows** — `nia-<version>-windows-x86_64-setup.exe`
- **Linux** — `nia-<version>-linux-<arch>.tar.gz` y luego ejecuta el `install.sh` que incluye

No necesitas cuenta ni conexión a internet; las sesiones se quedan en tu dispositivo. La app de escritorio está construida sobre [zgx](https://github.com/zeronsh/zgx) (Rust nativo con interfaz Luau de recarga en caliente, plugins, plantillas y temas) y se actualiza sola.

## Modo headless (CLI)

Para servidores y otras máquinas sin pantalla, como un VPS que mantiene los agentes en ejecución después de cerrar tu portátil. Solo Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/blankPen/Nia/main/scripts/install.sh | sh
nia status
```

El instalador arranca el motor como un servicio en segundo plano que sobrevive a los reinicios.

```bash
nia status      # modo local/sincronizado y estado del motor
nia update      # actualizar a la última versión
nia daemon start|stop|restart|status
```

## Sincronización entre dispositivos (opcional)

Empareja este dispositivo con otro que ya uses para lanzar un agente en un dispositivo y seguirlo o controlarlo desde otro:

```bash
nia daemon stop
nia login        # escribe el código de seis dígitos que muestra el otro dispositivo; nia logout deja el grupo
nia daemon start
```

Emparejar pone los dispositivos en un mismo grupo: pueden leer y escribir los archivos del espacio de trabajo de los demás, así que empareja solo dispositivos de confianza. Todo viaja por tu propio relay, solo cifrado: el relay nunca guarda una clave, un código, una conversación ni un archivo. Las sesiones locales existentes nunca se suben.

## Patrocinadores

Gracias a [The Context Company](https://www.thecontextcompany.com/) por patrocinar Nia. Tú también puedes ayudar a financiar el desarrollo de Nia [convirtiéndote en patrocinador en GitHub](https://github.com/sponsors/zeronsh).

---

¿Quieres contribuir o te interesa saber cómo funciona? [Pregúntale a DeepWiki](https://deepwiki.com/zeronsh/zeron), lee [ARCHITECTURE.md](ARCHITECTURE.md) o consulta [CONTRIBUTORS.md](CONTRIBUTORS.md) y [apps/zgx/README.md](apps/zgx/README.md).

Publicado bajo la [licencia MIT](LICENSE).
