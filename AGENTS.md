# Wattmarea: guía para agentes

Servicio en Rust con PostgreSQL y web en TypeScript. Lee el PVPC, lo envía a Shelly, mide el gasto de la casa y avisa por Telegram y mail. El producto se presenta en `README.md`; instalar y configurar, en la Wiki de GitHub; desarrollar y crear versiones, en `docs/desarrollo.md`; los cálculos y sus motivos, en `docs/funcionamiento.md`; el reconocimiento de aparatos, en `docs/identificacion.md`.

## Órdenes

| Para | Orden |
|---|---|
| Comprobar mientras trabajas | `./check.sh rapido` (sin base de datos) |
| Comprobar antes de dar algo por terminado | `./check.sh` |
| Una prueba | `DATABASE_URL=postgres://wattmarea:wattmarea@localhost:5433/postgres cargo test --test app <nombre>` |
| Crear una versión | `./release.sh patch\|minor\|major`, solo si te lo piden; no sube nada |
| Dar formato | `cargo fmt` |
| Arrancar todo | `./start.sh` (web en :8090, mails en :8025) |

`check.sh` revisa formato, clippy, pruebas, tipos de la web, migraciones y secretos. Solo enseña la salida de lo que falla. No toca `web/dist` ni la base de datos de la aplicación.

La web no tiene pruebas automáticas: un cambio visual se mira en el navegador, en escritorio, móvil (360 px) y modo oscuro.

## Ciclo de trabajo

1. **Entender.** Lee el código afectado y sus pruebas. Un fallo se reproduce antes de arreglarlo.
2. **Acordar.** Propón un plan y espera si cambia el esquema de datos, la seguridad, un cálculo de dinero, una dependencia o lo que ve el usuario más allá de lo pedido. Lo demás, hazlo directamente.
3. **Hacer.** El cambio más pequeño que lo resuelve, con una prueba que falle sin él.
4. **Comprobar.** `./check.sh`. Tras 3 intentos fallidos con el mismo error, para y explica qué has probado y qué opciones hay. No desactives pruebas ni avisos para que pase.
5. **Revisar.** Lee tu diff como si fuera de otra persona: casos límite, datos de otra cuenta, código sobrante.
6. **Contar.** Qué cambia, qué has comprobado y qué no.

Terminado significa: `./check.sh` pasa, lo visual se ha mirado y `README.md`, `docs/` o la Wiki reflejan el cambio. En `README.md` no van instrucciones de instalación ni configuración.

## Pide permiso antes de

- Hacer commit, push o una etiqueta de versión.
- Escribir en la base de datos `wattmarea` del puerto 5433: puede tener datos reales. Para probar, usa otra base.
- Parar un servidor o contenedor que no has arrancado tú, o borrar datos o volúmenes.
- Usar claves reales de Shelly, Telegram o mail.

No arranques dos servidores con la misma configuración: chocan en Telegram y en los límites de Shelly.

## Mapa

| Ruta | Contenido |
|---|---|
| `src/main.rs`, `lib.rs`, `config.rs` | Arranque, `AppState` y variables de entorno |
| `src/api/` | Rutas HTTP en `mod.rs`; un fichero por área |
| `src/jobs.rs` | Tareas periódicas: precios, envío a Shelly, lecturas, avisos y limpieza |
| `src/prices/` | Zonas, límites del día, `PriceProvider` y PVPC |
| `src/bill.rs` | Factura simulada y precios regulados (`REFERENCES`) |
| `src/shelly/` | Cliente de la nube de Shelly |
| `src/energy.rs`, `usage.rs`, `standby.rs` | Consumo y coste, cuándo se usa cada aparato, consumo fantasma |
| `src/assistant/` | `detect` busca usos, `classify` los nombra, `known` los reparte, `fridge` estima la nevera |
| `src/notify/`, `src/bot.rs` | Mensajes, gráfica PNG, mail y Telegram; órdenes del bot |
| `migrations/` | Esquema; se aplica al arrancar |
| `.github/workflows/` | `comprobar` en cada push a `main` y pull request, con las vulnerabilidades de las dependencias; `publicar` crea la imagen para x86 y ARM al subir una etiqueta |
| `tests/app.rs` | Integración, con PostgreSQL real y servicios simulados |
| `web/src/` | React sin librería de gráficas; `api.ts` tiene los tipos y `ui.tsx` las piezas comunes |

## Reglas que no se rompen

- **Migraciones:** nunca cambies una publicada. Añade `migrations/000N_nombre.sql`.
- **Dinero:** precios, impuestos y costes en `Decimal`. El histórico guarda la zona y los impuestos de su momento.
- **PVPC:** ya incluye los peajes y cargos de la energía; no los sumes otra vez. Los precios regulados de cada año se añaden al final de `REFERENCES`, sin cambiar los anteriores.
- **Versión:** solo se escribe en `Cargo.toml` y la cambia `release.sh`. Todo cambio que note quien usa Wattmarea añade una línea en «Sin publicar», en `CHANGELOG.md`. Qué número sube está en `docs/desarrollo.md`.
- **Asistente:** si cambias cómo detecta o clasifica, sube `VERSION` en `src/assistant/mod.rs`.
- **Tiempo:** UTC en la base de datos y zona de la cuenta para los días, con `day_bounds`. Hay días de 23 y 25 horas.
- **Cuentas:** toda consulta de datos de usuario filtra por `user_id`. Una ruta nueva se prueba también con otra cuenta.
- **Secretos:** la clave y la dirección de Shelly se guardan cifradas. No salen en respuestas, errores ni logs.
- **Shelly:** una tarifa por minuto como máximo, también tras reiniciar. Si falla o limita, se espera cada vez más.
- **SQL:** texto fijo con parámetros `$1`; nunca lo montes con datos.
- **Errores:** `AppError::bad` para lo que lee el usuario; lo interno va al log y la web recibe un mensaje genérico.
- **Pruebas:** no llaman a servicios reales. Shelly y Telegram se simulan con `wiremock`; las respuestas de precios están en `tests/fixtures/`.
- **GitHub Actions:** solo runners de GitHub, nunca uno propio. Acciones fijadas a un commit y sin claves de la aplicación.
- **Repositorio público:** nada de datos personales, lecturas reales ni horarios de una casa en código, pruebas, capturas o commits.

## Estilo

- Español en interfaz, comentarios y documentos; identificadores en inglés. Frases cortas, sin jerga.
- Los comentarios explican el porqué, no lo que ya dice el código.
- Usa lo que hay antes de añadir una dependencia o una abstracción.
- En las gráficas, el color nunca es la única pista: hay texto o tabla. Azul, amarillo y rojo son franjas de precio; el consumo es violeta (`--series`).

Si descubres una regla que el código no deja ver, añádela aquí en una línea. Si algo de esta guía ya no es cierto, corrígelo.
