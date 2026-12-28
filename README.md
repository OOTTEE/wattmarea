# Wattmarea

[![Comprobar](https://github.com/OOTTEE/wattmarea/actions/workflows/comprobar.yml/badge.svg)](https://github.com/OOTTEE/wattmarea/actions/workflows/comprobar.yml)

**Cuánto cuesta la luz ahora, cuánto gasta tu casa y en qué.**

Con la tarifa regulada (PVPC), la luz cambia de precio cada hora: poner la lavadora a las 14:00 o a las 21:00 no cuesta lo mismo. Pero la factura llega un mes después y no dice en qué se fue el dinero.

Wattmarea junta el precio de cada hora con lo que mide tu [Shelly](https://www.shelly.com). Te dice si conviene esperar, cuánto llevas gastado y qué aparatos gastan más. Funciona en tu propio equipo y los datos se quedan en él.

![Si conviene gastar ahora, el precio de cada hora y el consumo de la casa debajo](docs/precio.png)

## Qué puedes hacer

- **Decidir de un vistazo.** Si ahora es buen momento y, si no, a qué hora baja el precio.
- **Saber lo que gastas de verdad.** Hoy, este mes y años anteriores, con el precio de cada hora y una simulación de tu próxima factura.
- **Ver en qué se va.** El consumo de cada aparato y si lo usas en las horas caras.
- **Descubrir el consumo fantasma.** Lo que gasta la casa sin usar nada, con aviso si sube.
- **Enterarte sin abrir la web.** Cada noche, los precios de mañana y el gasto de ayer, por Telegram o mail.
- **Reconocer aparatos sin más medidores.** Un asistente, en pruebas, distingue lavadora, secadora u horno por la forma de su consumo.

![En qué se va el consumo y cuándo se usa cada aparato](docs/dispositivos.png)

*Capturas con el consumo de una casa inventada.*

## Pruébalo

Necesitas la tarifa **PVPC** en la Península, Baleares, Ceuta o Melilla, y un equipo siempre encendido, x86 o ARM de 64 bits. Para medir el gasto, un **Shelly EM o Pro EM**; sin él funcionan los precios y sus avisos.

Se instala con contenedores, sin compilar nada: **[guía de instalación](https://github.com/OOTTEE/wattmarea/wiki/Instalar)**.

## Cómo está hecho

```mermaid
flowchart LR
    ree[ESIOS<br>precios por hora] --> app
    shelly[Shelly Cloud<br>consumo] <--> app
    app[Servidor<br>Rust] <--> db[(PostgreSQL)]
    app <--> web[Web<br>React y TypeScript]
    app <--> tg[Telegram]
    app --> mail[Mail]
```

- **Un solo servicio.** La API y las tareas periódicas van juntas en un programa en Rust, con PostgreSQL como única dependencia.
- **Dinero exacto.** Los costes se calculan en decimal, no en coma flotante, y el histórico guarda los impuestos de su momento.
- **Reconocimiento sin IA externa.** El [algoritmo](docs/identificacion.md) es local, se puede explicar y aprende de tus respuestas.
- **Privacidad.** Las claves de Shelly se guardan cifradas y ligadas a su cuenta.
- **Pruebas con una base de datos real.** Se ejecutan en GitHub con cada cambio, y cada versión se publica como imagen para x86 y ARM.

## Documentación

| Si quieres | Mira |
|---|---|
| Instalar, configurar, actualizar o resolver un problema | [Wiki](https://github.com/OOTTEE/wattmarea/wiki) |
| Saber cómo se calcula cada cifra | [Cómo funciona](docs/funcionamiento.md) |
| Entender cómo se reconocen los aparatos | [Cómo se identifican](docs/identificacion.md) |
| Cambiar el código o crear una versión | [Desarrollar](docs/desarrollo.md) |
| Ver qué ha cambiado | [Cambios](CHANGELOG.md) |

## Límites

La factura es una simulación: tu medidor y el contador oficial no miden exactamente igual. No calcula el bono social ni los excedentes de placas. Canarias y el mercado libre no están disponibles. Los precios son de [ESIOS](https://www.esios.ree.es/es/pvpc), de Red Eléctrica. Wattmarea no está afiliado a Shelly ni a Red Eléctrica.

## Licencia

[MIT no comercial (MITNC)](LICENSE): puedes usar, cambiar y compartir Wattmarea gratis, pero no venderlo ni usarlo con fines comerciales sin permiso. La fuente Liberation Sans tiene [su propia licencia](assets/fonts/LICENSE).
