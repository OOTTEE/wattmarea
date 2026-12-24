# Wattmarea

Precio de la luz (PVPC), gasto real con Shelly y avisos diarios.

- Precio actual, de hoy y de mañana, con impuestos.
- Envío del precio de cada hora a la tarifa en vivo de Shelly.
- Potencia, consumo y coste con un Shelly EM o Pro EM.
- Aviso por Telegram y mail, con gráfica, cuando se publican los precios del día siguiente.
- Resumen opcional del gasto del día anterior, a partir de las 8:00.
- Bot de Telegram con consultas: /ahora, /hoy, /manana y /gasto.
- Cuentas de usuario con verificación por mail.

Servicio en Rust, PostgreSQL y web en TypeScript (React).

## Desarrollo

Necesitas Rust 1.94 o posterior, Node 24 y Podman.

```sh
./start.sh
```

Crea `.env` si no existe, levanta PostgreSQL (puerto 5433) y Mailpit, compila la web si ha cambiado y arranca el servidor en http://localhost:8090. Con Ctrl+C se para el servidor; `podman compose stop` para lo demás.

Los valores de `.env` con espacios o `<>` van entre comillas simples.

Al registrarte, el mail de confirmación llega a Mailpit: http://localhost:8025. Para trabajar en la web con recarga automática: `cd web && npm run dev`, con `./start.sh` en otra terminal.

## Pruebas

```sh
export DATABASE_URL=postgres://wattmarea:wattmarea@localhost:5433/wattmarea
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

Cada prueba de integración usa una base de datos temporal. Shelly y Telegram están simulados.

## Todo en contenedores

```sh
podman compose --profile app up -d --build
```

En `.env`, `SMTP_URL` debe apuntar a un servidor accesible desde el contenedor; para usar Mailpit, `smtp://mail:1025`.
Para publicarlo en internet: proxy con HTTPS delante, `PUBLIC_URL=https://…`, `TRUST_PROXY=true`, SMTP real y otra contraseña en `POSTGRES_PASSWORD`.

## Conectar Shelly

Desde **Ajustes**, cada usuario configura:

1. **Precio:** en la app de Shelly, precios de la energía → tarifa en vivo → copia la dirección de «Pedido». Wattmarea envía el precio en €/kWh al cambiar la hora. Shelly admite como máximo una actualización por minuto; el último intento se guarda en la base de datos para respetarlo también tras un reinicio.
2. **Medidor:** ajustes de usuario → clave de autorización en la nube, más el identificador del dispositivo. La clave también permite controlar los dispositivos; aquí solo se usa para leer.

Ambos se guardan cifrados con `APP_SECRET`. Si la pierdes, hay que volver a introducirlos.

## Telegram

Crea un bot con @BotFather y pon su token en `TELEGRAM_BOT_TOKEN`. Cada usuario se vincula desde Ajustes. No hace falta un dominio público.

## Cómo se calcula

- El PVPC viene de ESIOS (Red Eléctrica), con apiDatos como reserva para la Península. Los precios de mañana se buscan desde las 20:15, hora de Madrid.
- Precio final = PVPC × (1 + impuesto eléctrico) × (1 + IVA). Los porcentajes se editan en Ajustes.
- El consumo sale de la diferencia del contador cada 5 minutos. Los huecos de más de 15 minutos se reparten por horas y se marcan como estimados.
- No incluye potencia contratada ni alquiler del contador: no sustituye a la factura.

Las gráficas de los avisos usan Liberation Sans (licencia SIL OFL, en `assets/fonts`).

## Ampliar

- **Canarias:** falta confirmar cómo aplica ESIOS la hora local; por eso no aparece como zona.
- **Otro país:** implementa `PriceProvider` (`src/prices/mod.rs`) y añade su zona a `ZONES`.
- **Otro canal:** implementa `Notifier` (`src/notify/mod.rs`) y añade el tipo a la tabla `notification_channels`.
