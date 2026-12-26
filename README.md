# Wattmarea

Precio de la luz (PVPC), gasto real con Shelly y avisos diarios.

- Precio actual y gráfica por día, semana o mes, desde junio de 2021 hasta mañana, con impuestos y con el consumo de la casa detrás.
- Envío del precio de cada hora a la tarifa en vivo de Shelly.
- Potencia, consumo y coste con un Shelly EM o Pro EM.
- Tres franjas de color por nivel de precio: barata, media y cara.
- Consumo y gasto por dispositivos, con una línea de tiempo de cuándo se usan.
- Consumo fantasma: lo que gasta la casa sin usar nada, con aviso si sube.
- Histórico por día, mes y año, con la potencia cada 5 minutos.
- Avisos por Telegram y mail a varias personas. Cada una recibe los precios del día siguiente, con gráfica, el gasto del día anterior o ambos.
- Bot de Telegram con consultas: /ahora, /hoy, /manana, /gasto y /baja.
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
2. **Medidores:** ajustes de usuario → clave de autorización en la nube, más el identificador del dispositivo. La clave también permite controlar los dispositivos; aquí solo se usa para leer.

Puedes añadir hasta 10 medidores de la misma cuenta de Shelly: EM, Pro EM, enchufes y relés con medición.

Toda pinza suma al total de la instalación, salvo que marques **Excluida de la suma total**. Márcala si mide una línea que otra pinza ya cuenta: su consumo se ve en «Por dispositivos», con los aparatos que indiques, y lo demás queda como «Resto de la casa». Puedes cambiarlo cuando quieras; cuenta desde ese momento y no altera el histórico.

Al quitar un medidor se conservan sus lecturas. Para sustituirlo, quita antes el viejo.

La dirección de la tarifa y la clave se guardan cifradas con `APP_SECRET`. Si la pierdes, hay que volver a introducirlas.

## Telegram

Crea un bot con @BotFather y pon su token en `TELEGRAM_BOT_TOKEN`. No hace falta un dominio público.

## Avisos a otras personas

En **Ajustes → Avisos → Añadir persona**, hasta 20 por cuenta. No necesitan cuenta en Wattmarea.

- **Telegram:** envíale el enlace de invitación, que sirve una vez. Un chat pertenece a una sola cuenta.
- **Mail:** recibe un enlace y no se le envía ningún aviso hasta que lo acepta. El enlace usa `PUBLIC_URL`: con `localhost` solo funciona en tu equipo.
- **Gasto:** quien no lo tenga activado tampoco puede consultarlo con /gasto.
- **Baja:** enlace en cada aviso por mail, o /baja en Telegram.

## Cómo se calcula

- El PVPC viene de ESIOS (Red Eléctrica), con apiDatos como reserva para la Península. Los precios de mañana se buscan desde las 20:15, hora de Madrid. Los de días pasados se descargan la primera vez que se abren y quedan en la base de datos. Antes del 1 de junio de 2021 el PVPC era otra tarifa y no se muestra.
- Precio final = PVPC × (1 + impuesto eléctrico) × (1 + IVA). Los porcentajes se editan en Ajustes y se aplican también a los precios de fechas pasadas, aunque entonces fueran otros.
- El consumo sale de la diferencia del contador cada 5 minutos. Los huecos de más de 15 minutos se reparten por horas y se marcan como estimados.
- Las franjas dividen en tres partes iguales la distancia entre el precio mínimo y el máximo del día. Si todas las horas cuestan lo mismo, todas son «media».
- No incluye potencia contratada ni alquiler del contador: no sustituye a la factura.

## Cuándo se usan los dispositivos

La línea de tiempo de «Por dispositivos» tiene una fila por pinza excluida y va de 24 horas a 1 año.

- «En uso» es una media de más de 10 W entre dos lecturas, cada 5 minutos. Un uso muy corto ocupa el tramo entero.
- El color es la franja del precio de cada hora: barata, media o cara.
- Hasta 1 semana, los tramos son los medidos. En 1 mes cada marca agrupa 1 hora; en 3 meses, 6 horas; y en 6 meses y 1 año, un día. Toma el color de la franja en la que más se gastó.
- Los huecos de más de 15 minutos sin lecturas quedan en blanco.
- Los dispositivos con menos de 60 W de media en uso, como las luces, comparten una fila que se puede desplegar.

## Consumo fantasma

- El valor de cada día es el percentil 5 de la potencia de la casa. Solo cuentan los días terminados con más de 20 horas de lecturas.
- Se muestra la mediana de los últimos 7 días. El coste usa el precio medio de los últimos 30 días, sin ponderar por horas, porque es un gasto constante.
- Se avisa a quien recibe el gasto si 3 días seguidos superan lo normal en más de un 25 % y 10 W; como mucho, una vez cada 14 días.
- Si la casa vierte a la red no se calcula: la pinza ya no mide todo el consumo.

## Histórico

| Tabla | Contenido | Tamaño aproximado por casa y año |
|---|---|---|
| `energy_samples` | Potencia y contador cada 5 minutos | 11 MB |
| `energy_hourly` | kWh por hora, con su zona e impuestos | 1 MB |
| `energy_daily` | Total de cada día cerrado, con el coste ya fijado | menos de 0,1 MB |
| `device_hourly` | kWh por hora de cada pinza excluida del total | 1 MB |

Nada de esto se borra. Si cambias o desconectas el medidor, sus lecturas se conservan. Wattmarea no hace copias de seguridad: usa `pg_dump` y guarda también `APP_SECRET`.

Las gráficas de los avisos usan Liberation Sans (licencia SIL OFL, en `assets/fonts`).

## Asistente de aparatos (en pruebas)

Desactivado por defecto; se activa en Ajustes. Reconoce lavadora, secadora, lavavajillas, horno, vitro, microondas, secador de pelo, termo y aire por la forma de su consumo. En el total de la casa no ve lo que gasta menos de 300 W, como la nevera; en una pinza de aparatos, desde 50 W durante 10 minutos.

1. **Lecturas** (`power_fine`): potencia cada 10 segundos, 14 días (unos 15 MB por medidor). Shelly solo envía datos nuevos cuando el consumo cambia. Si falla o limita, se espera cada vez más, hasta 10 minutos.
2. **Detección** (`src/assistant/detect.rs`): empareja subidas y bajadas de potencia y junta los tramos del mismo uso. Resta lo que ya miden otras pinzas; una pinza con varios aparatos se analiza aparte. Tras calentar, sigue la oscilación del motor de la lavadora hasta el final del centrifugado, y no pregunta hasta entonces. Un posible lavavajillas espera a su segundo calentamiento.
3. **Clasificación** (`src/assistant/classify.rs`): compara potencia, duración, calentamientos y oscilación posterior con valores orientativos y con tus ejemplos. «Desconocido» siempre compite.
4. **Aprendizaje:** respondes en el Panel o por Telegram, o avisas antes con `/perfilar`.

5. **Reparto** (`src/assistant/known.rs`): lo confirmado, o reconocido con un 85 % o más, aparece en «Por dispositivos» y «Cuándo se usan» como estimado. Se resta del resto de la casa y nunca supera lo medido en cada hora.

La confianza se limita según los ejemplos confirmados de cada aparato: 60 % sin ninguno, 80 % con uno o dos y 95 % desde tres. Desde el 85 % se asigna solo, y uno de cada diez se pregunta igualmente. Las preguntas van solo a la persona elegida: hasta 3 al día, de 9:00 a 22:00, y caducan en 24 horas.

## Ampliar

- **Canarias:** falta confirmar cómo aplica ESIOS la hora local; por eso no aparece como zona.
- **Otro país:** implementa `PriceProvider` (`src/prices/mod.rs`) y añade su zona a `ZONES`.
- **Otro canal:** implementa `Notifier` (`src/notify/mod.rs`) y añade el tipo a la tabla `notification_channels`.
