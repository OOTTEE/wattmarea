# Wattmarea

**Cuánto cuesta la luz ahora, cuánto gasta tu casa y en qué.**

Wattmarea junta el precio de la luz por horas (PVPC) con lo que mide tu Shelly. Ves el coste real de cada hora, mes y aparato, y recibes cada noche los precios de mañana. Se instala en tu equipo y los datos se guardan en él.

![Si conviene gastar ahora, el precio de cada hora y el consumo de la casa debajo](docs/precio.png)

## Qué hace

- **Qué hacer ahora:** si es buen momento para gastar y, si no, a qué hora baja el precio.
- **Precio por horas**, con impuestos, de hoy y de mañana, y de cualquier día desde junio de 2021. Tres colores: barata, media y cara.
- **Gasto real** de hoy, del mes y de años anteriores, con el precio de cada hora.
- **Consumo por dispositivos** y cuándo se usan, para ver si coinciden con las horas caras.
- **Consumo fantasma:** lo que gasta la casa sin usar nada, con aviso si sube.
- **Precio en Shelly:** actualiza la tarifa en vivo de tu cuenta cada hora.
- **Avisos por Telegram y mail:** los precios de mañana y el gasto de ayer, a las personas que elijas.
- **Asistente de aparatos, en pruebas:** reconoce lavadora, secadora u horno por la forma de su consumo, y estima la nevera.

![En qué se va el consumo y cuándo se usa cada aparato](docs/dispositivos.png)

*Capturas con el consumo de una casa inventada.*

## Qué necesitas

- Tarifa **PVPC** en la Península, Baleares, Ceuta o Melilla. Canarias y el mercado libre no están disponibles.
- Un equipo siempre encendido: si se para, no hay lecturas ni avisos.
- Para medir el gasto, un **Shelly EM o Pro EM** conectado a Shelly Cloud. También valen enchufes y relés con medición. Sin Shelly funcionan los precios y sus avisos.

## Instalar

Son dos formas de arrancar lo mismo; usa solo una a la vez. Probado en Linux.

### Con contenedores

Necesitas [Podman](https://podman.io/docs/installation) con `podman compose`, y `openssl`.

```sh
git clone https://github.com/OOTTEE/wattmarea.git
cd wattmarea
[ -f .env ] || (umask 077 && sed "s/^APP_SECRET=.*/APP_SECRET=$(openssl rand -hex 32)/; s/localhost:1025/mail:1025/" .env.example > .env)
podman compose --profile app up -d --build
```

### Con el código, para desarrollar

Necesitas Rust 1.94 o posterior, Node 24, Podman con `podman compose`, y `openssl`.

```sh
git clone https://github.com/OOTTEE/wattmarea.git
cd wattmarea
./start.sh
```

Crea `.env`, levanta la base de datos, compila la web y arranca el servidor. Con Ctrl+C se para el servidor; con `podman compose stop`, lo demás.

### Primer acceso

1. Abre http://localhost:8090 y crea tu cuenta.
2. Confirma el mail. De serie, los mails no salen de tu equipo: están en http://localhost:8025.
3. En **Ajustes → Zona e impuestos**, pon los porcentajes de tu última factura.

## Configurar

### Medir el gasto

En **Ajustes → Medidores → Añadir medidor**:

1. En la app de Shelly, abre los ajustes de usuario y copia el servidor y la **clave de autorización en la nube**.
2. Copia el identificador del dispositivo, que está en su información.
3. Pulsa **Comprobar** y elige la pinza.

La clave también permite controlar tus dispositivos; Wattmarea solo la usa para leer y la guarda cifrada.

Puedes añadir hasta 10 medidores. Todos suman al total de la casa. Si uno mide una línea que otro ya cuenta, márcalo como **Excluida de la suma total**: aparecerá en «En qué se va» sin contarse dos veces.

### Simular la factura

En **Factura**, pon la potencia contratada y el último día de tu última factura. Verás cuánto llevas y cuánto pagarás al cierre, con las líneas de una factura del PVPC. Los precios regulados vienen puestos y puedes cambiarlos.

En el selector de importes, **Coste completo** suma a tu consumo la potencia, el bono social y el contador.

### Enviar el precio a Shelly

En la app de Shelly, abre los precios de la energía, activa la tarifa en vivo (API) y copia la dirección de «Pedido». Pégala en **Ajustes → Enviar el precio a Shelly**.

### Telegram

1. Crea un bot con [@BotFather](https://t.me/BotFather).
2. Pon su token en `TELEGRAM_BOT_TOKEN`, en `.env`, y reinicia.
3. En **Ajustes → Avisos → Añadir persona**, elige Telegram y abre el enlace de invitación.

| Orden | Respuesta |
|---|---|
| `/ahora` | Precio de este momento |
| `/hoy`, `/manana` | Precios del día, con gráfica |
| `/gasto` | Potencia y gasto de hoy, de ayer y del mes |
| `/perfilar` | Enseña al asistente cómo gasta un aparato que vas a encender |
| `/baja` | Deja de recibir avisos |

### Mail real

En `.env`, con los datos de tu proveedor:

```sh
SMTP_URL=smtps://usuario:clave@smtp.ejemplo.com:465
MAIL_FROM='Wattmarea <usuario@ejemplo.com>'
```

Si el usuario o la clave llevan símbolos, codifícalos: `@` es `%40`. En Gmail hace falta una [contraseña de aplicación](https://support.google.com/accounts/answer/185833).

### Avisar a más personas

En **Ajustes → Avisos → Añadir persona**, hasta 20. No necesitan cuenta y eliges qué recibe cada una: precios, gasto o ambos. Solo quien recibe el gasto puede consultarlo.

- **Telegram:** el enlace de invitación sirve una vez.
- **Mail:** la persona debe aceptar antes de recibir nada. Con `PUBLIC_URL` en `localhost`, su enlace solo funciona en tu equipo.

### Asistente de aparatos

Actívalo en **Ajustes → Asistente de aparatos**, marca los que hay en casa y elige a quién se pregunta. Cuando detecte un uso preguntará qué era, hasta 3 veces al día. Tus respuestas le enseñan; así [identifica los aparatos](docs/identificacion.md). No ve aparatos de poco consumo, como la nevera.

### Variables de `.env`

Los valores con espacios o `<>` van entre comillas simples. Los cambios se aplican al reiniciar: `./start.sh`, o la misma orden de `podman compose` de la instalación.

| Variable | Para qué sirve | De serie |
|---|---|---|
| `APP_SECRET` | Cifra las claves de Shelly. Obligatoria; si la pierdes, hay que volver a ponerlas | La crea la instalación |
| `DATABASE_URL` | Conexión a PostgreSQL. En contenedores la fija `compose.yaml` | Base local, puerto 5433 |
| `PUBLIC_URL` | Dirección que abren los usuarios; va en los enlaces de los mails | `http://localhost:8090` |
| `BIND` | Dirección y puerto del servidor. En contenedores la fija `compose.yaml` | `127.0.0.1:8090` |
| `WEB_DIR` | Carpeta de la web compilada. En contenedores la fija `compose.yaml` | `web/dist` |
| `REGISTRATION_OPEN` | Permite crear cuentas nuevas | `true` |
| `TRUST_PROXY` | `true` solo con un proxy propio delante | `false` |
| `SMTP_URL`, `MAIL_FROM` | Servidor de mail y remitente | Buzón de pruebas |
| `TELEGRAM_BOT_TOKEN` | Token del bot; vacío lo desactiva | Vacío |
| `POSTGRES_PASSWORD` | Contraseña de la base de datos en contenedores. Ponla antes del primer arranque | `wattmarea` |
| `RUST_LOG` | Detalle de los registros | `info` |

## Publicar en internet

El servidor solo escucha en tu equipo. Para abrirlo hace falta un proxy con HTTPS delante, y en `.env`:

- `PUBLIC_URL=https://…` y `TRUST_PROXY=true`.
- Mail real y otra `POSTGRES_PASSWORD`.
- `REGISTRATION_OPEN=false` cuando ya tengas tu cuenta, si no quieres más.

## Copias de seguridad

Wattmarea no las hace. Guarda la base de datos y, aparte, el valor de `APP_SECRET`:

```sh
podman compose exec -T db pg_dump -U wattmarea wattmarea > copia.sql
```

## Si algo falla

- **Shelly no acepta la clave:** `./check-shelly.sh` la comprueba sin guardarla.
- **No llega el mail de confirmación:** de serie está en http://localhost:8025, no en tu correo.
- **No aparecen los precios de mañana:** se buscan desde las 20:15, hora de Madrid.
- **¿Está en marcha?** http://localhost:8090/health. Registros: en la terminal de `./start.sh`, o `podman compose logs app`.

## Límites

La factura es una simulación del PVPC: el medidor y el contador oficial no miden exactamente igual, y no calcula el descuento del bono social ni excedentes de placas. Los precios vienen de [ESIOS](https://www.esios.ree.es/es/pvpc), de Red Eléctrica. No está afiliado a Shelly ni a Red Eléctrica.

## Versiones

Wattmarea usa [versionado semántico](https://semver.org/lang/es/): `MAYOR.MENOR.PARCHE`. Los cambios de cada una están en [CHANGELOG.md](CHANGELOG.md) y la tuya, al pie de la web.

| Sube | Cuándo | Al actualizar |
|---|---|---|
| Parche | Se corrige un error | Reiniciar |
| Menor | Hay algo nuevo o cambia un cálculo, y todo lo anterior sigue sirviendo | Reiniciar |
| Mayor | Hay que hacer algo a mano: variable de `.env` quitada o cambiada, otra versión de PostgreSQL, función retirada | Leer CHANGELOG.md antes |

Hasta la 1.0.0, lo que exija hacer algo a mano sube el número menor y se avisa en CHANGELOG.md. Las migraciones se aplican solas y no se deshacen: para volver a una versión anterior hace falta una copia de la base de datos de entonces.

Para crear una versión desde `main`: `./release.sh patch`, `minor` o `major`. Comprueba el proyecto y crea el commit y la etiqueta, sin subirlos. Al subir la etiqueta, GitHub comprueba el proyecto y publica en `ghcr.io/oottee/wattmarea` la imagen para x86 y ARM, ambas de 64 bits: `X.Y.Z` y `estable` sirven para las dos, y `X.Y.Z-amd64` o `X.Y.Z-arm64`, para una.

## Más información

- [Cómo funciona](docs/funcionamiento.md): cálculos, datos que se guardan y cómo ampliarlo.
- [Cómo se identifican los aparatos](docs/identificacion.md): el algoritmo, con ejemplos y límites.
- [AGENTS.md](AGENTS.md): guía para desarrollar, para personas y agentes. `./check.sh` pasa todas las comprobaciones.

## Licencia

[MIT no comercial (MITNC)](LICENSE): puedes usar, cambiar y compartir Wattmarea gratis, pero no venderlo ni usarlo con fines comerciales sin permiso. La fuente Liberation Sans tiene [su propia licencia](assets/fonts/LICENSE).
