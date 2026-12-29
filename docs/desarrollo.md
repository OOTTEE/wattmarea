# Desarrollar Wattmarea

Para usarlo sin tocar el código, mira la [Wiki](https://github.com/OOTTEE/wattmarea/wiki).

## Arrancar

Necesitas Rust 1.94 o posterior, Node 24, [Podman](https://podman.io/docs/installation) con `podman compose`, y `openssl`. Probado en Linux.

```sh
git clone https://github.com/OOTTEE/wattmarea.git
cd wattmarea
./start.sh
```

Crea `.env`, levanta la base de datos, compila la web y arranca el servidor en http://localhost:8090. Los mails no salen de tu equipo: están en http://localhost:8025. Con Ctrl+C se para el servidor; con `podman compose stop`, lo demás.

Para compilar y probar la imagen de contenedor, sin `./start.sh` en marcha:

```sh
[ -f .env ] || (umask 077 && sed "s/^APP_SECRET=.*/APP_SECRET=$(openssl rand -hex 32)/; s/localhost:1025/mail:1025/" .env.example > .env)
podman compose --profile app up -d --build
```

Las variables de `.env` están en la [Wiki](https://github.com/OOTTEE/wattmarea/wiki/Variables).

## Comprobar

`./check.sh` pasa todas las comprobaciones, las mismas que GitHub en cada cambio. `./check.sh rapido` no usa la base de datos. Las reglas del proyecto, para personas y agentes, están en [AGENTS.md](../AGENTS.md).

En cada cambio, GitHub busca además vulnerabilidades conocidas en las dependencias, con `cargo audit` y `npm audit`. Dependabot propone las actualizaciones cada semana.

`./check-shelly.sh` comprueba una clave de Shelly sin guardarla.

## Proponer un cambio

Cada cambio va en su rama y entra en `main` con un pull request. Su plantilla pide qué se ha comprobado y si hay que actualizar el README o la Wiki. Los agentes siguen los pasos de [AGENTS.md](../AGENTS.md#flujo-de-una-tarea).

## Versiones

Wattmarea usa [versionado semántico](https://semver.org/lang/es/): `MAYOR.MENOR.PARCHE`. Los cambios de cada una están en [CHANGELOG.md](../CHANGELOG.md).

| Sube | Cuándo | Al actualizar |
|---|---|---|
| Parche | Se corrige un error | Reiniciar |
| Menor | Hay algo nuevo o cambia un cálculo, y todo lo anterior sigue sirviendo | Reiniciar |
| Mayor | Hay que hacer algo a mano: variable de `.env` quitada o cambiada, otra versión de PostgreSQL, función retirada | Leer CHANGELOG.md antes |

Hasta la 1.0.0, lo que exija hacer algo a mano sube el número menor y se avisa en CHANGELOG.md. Las migraciones se aplican solas y no se deshacen.

Para crear una versión desde `main`: `./release.sh patch`, `minor` o `major`. Comprueba el proyecto y crea el commit y la etiqueta, sin subirlos. Al subir la etiqueta, GitHub publica la imagen en `ghcr.io/oottee/wattmarea`:

- `X.Y.Z` y `estable`: para x86 y ARM de 64 bits; se descarga la del equipo.
- `X.Y.Z-amd64` y `X.Y.Z-arm64`: para una sola arquitectura.
