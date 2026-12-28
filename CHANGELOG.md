# Cambios

Formato de [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/) y [versionado semántico](https://semver.org/lang/es/). Qué sube cada número está en el [guía de desarrollo](docs/desarrollo.md#versiones).

## [Sin publicar]

## [0.4.1] - 2026-12-28

### Corregido

- Muchos inicios de sesión a la vez ya no agotan la memoria del servidor: las contraseñas se comprueban de dos en dos.

## [0.4.0] - 2026-12-28

### Añadido

- Cada versión se publica también como imagen de contenedor ya compilada, para x86 y ARM de 64 bits.
- La nevera aparece en «En qué se va» con su consumo estimado, sin necesidad de otra pinza. Se calcula por el ritmo de su motor de madrugada y necesita el asistente activado.

## [0.3.0] - 2026-12-27

### Añadido

- La página de entrada dice si es buen momento para gastar y a qué hora baja el precio.
- El último uso sin nombre se confirma con un toque desde la entrada.

### Cambiado

- El panel se reparte en tres páginas: Hoy, Consumo y Aparatos. «Salir» está en Ajustes.
- Consumo: un solo selector de periodo para el gasto y los dispositivos, y se abre en el mes.
- Aparatos: cada pinza lleva dentro lo que se reconoce en ella, y lo que gasta poco va junto.
- El consumo de la casa sale debajo de los precios, con las mismas horas, y tiene un color propio en toda la web.
- El desglose de impuestos se abre con «Ver impuestos».
- Ajustes: cada medidor ocupa una línea; el identificador, la última lectura y «Quitar» están al editarlo.

### Corregido

- Accesibilidad: las gráficas se leen con el teclado y un lector de pantalla, la franja de cada uso se distingue sin el color, las zonas de pulsación son mayores y cada página tiene su título.

## [0.2.0] - 2026-12-27

### Añadido

- La web, los registros y `wattmarea --version` dicen qué versión está en marcha.
- Asistente: «Otro…» en Telegram abre la lista completa de aparatos.
- Asistente: el panel enseña qué parte del consumo tiene nombre y cuánto falta para dejar de estar en pruebas.

### Cambiado

- Asistente: un horno con varias resistencias es un solo uso.
- Asistente: responder «Otro» enseña qué no confundir.
- Asistente: al cambiar el detector se revisan los 14 días guardados, sin perder respuestas.
- Asistente: el panel muestra primero lo pendiente de responder.

## [0.1.0] - 2026-12-27

Primera versión numerada. Reúne todo lo anterior.

### Añadido

- Precio PVPC por horas, con impuestos, explorador de otros días y avisos por Telegram y mail.
- Envío del precio a Shelly como tarifa en vivo.
- Consumo y coste de la casa y de cada pinza, histórico y consumo fantasma.
- Factura simulada del PVPC y coste completo.
- Asistente de aparatos, en pruebas.

[Sin publicar]: https://github.com/OOTTEE/wattmarea/compare/v0.4.1...HEAD
[0.4.1]: https://github.com/OOTTEE/wattmarea/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/OOTTEE/wattmarea/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/OOTTEE/wattmarea/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/OOTTEE/wattmarea/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/OOTTEE/wattmarea/releases/tag/v0.1.0
