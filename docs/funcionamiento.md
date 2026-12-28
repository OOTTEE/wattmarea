# Cómo funciona Wattmarea

Detalle de los cálculos, los datos que se guardan y cómo ampliarlo. Para instalar y configurar, mira la [Wiki](https://github.com/OOTTEE/wattmarea/wiki).

## Precio y coste

- El PVPC viene de ESIOS (Red Eléctrica), con apiDatos como reserva para la Península. Los precios de mañana se buscan desde las 20:15, hora de Madrid. Los de días pasados se descargan la primera vez que se abren y quedan en la base de datos. Antes del 1 de junio de 2021 el PVPC era otra tarifa y no se muestra.
- Precio final = PVPC × (1 + impuesto eléctrico) × (1 + IVA). Los porcentajes se editan en Ajustes y se aplican también a los precios de fechas pasadas, aunque entonces fueran otros.
- El consumo sale de la diferencia del contador cada 5 minutos. Los huecos de más de 15 minutos se reparten por horas y se marcan como estimados.
- Las franjas dividen en tres partes iguales la distancia entre el precio mínimo y el máximo del día. Si todas las horas cuestan lo mismo, todas son «media».
- El PVPC ya incluye los peajes y cargos de la energía. No incluye potencia, bono social ni contador: los añade «Coste completo».

## Factura simulada

`src/bill.rs` calcula las mismas líneas que una factura del PVPC (2.0TD) y redondea cada una al céntimo:

| Línea | Cálculo |
|---|---|
| Potencia | kW × €/kW y año × días ÷ días del año, en punta, valle y margen de comercialización |
| Energía | kWh × PVPC de cada hora. Los peajes y cargos se separan para enseñarlos, no se suman |
| Bono social y contador | €/día × días |
| Impuesto de electricidad | Sobre potencia, energía y bono social |
| IVA | Sobre todo lo anterior y el contador |

- **Punta, llano y valle** salen del peaje que ESIOS publica para cada hora (`prices.toll_mwh`), que ya tiene en cuenta festivos y zonas. La fuente de reserva no lo separa: esos kWh van enteros en el coste de la energía.
- **Precios regulados:** están en `REFERENCES`, con la fecha desde la que valen. Hay que añadir los de cada año cuando salgan en el BOE; mientras tanto se usan los últimos y la pantalla avisa. Cada cuenta puede poner los suyos.
- **Periodo:** va de un corte al siguiente. Con el último día de una factura real, los demás se cuentan por meses; sin él, son meses naturales.
- **Cambios de contrato o impuestos:** se guardan con su fecha (`bill_terms`, `tax_rates`) y no alteran las facturas anteriores. Los impuestos son los del último día del periodo.
- **Horas sin lecturas:** antes de la primera lectura o después de la última se usa tu consumo medio a esa hora, con su precio real. Hace falta un día de lecturas.
- **Previsión:** para las horas que faltan, ese mismo consumo y el precio medio de la energía a esa hora desde 14 días antes del periodo. No conoce los festivos futuros.
- **Coste completo:** suma la parte fija de cada día con lecturas a los totales de día, mes y año. No se reparte por horas ni aparatos, porque apagarlos no la reduce.
- **No calcula** el descuento del bono social, los excedentes de placas ni el impuesto mínimo.

## Envío a Shelly y lecturas

- El precio se envía en €/kWh al cambiar la hora. Shelly admite como máximo una actualización por minuto; el último intento se guarda en la base de datos para respetarlo también tras un reinicio.
- Las pinzas se leen cada 5 minutos de la nube de Shelly. Toda pinza suma al total, salvo las excluidas, cuyo consumo se resta del «Resto de la casa». Cambiarlo cuenta desde ese momento y no altera el histórico.

## El consejo de Hoy

Busca las próximas horas de franja barata que cuesten al menos un 10 % menos que ahora. Si hoy no quedan, mira mañana en cuanto hay precios.

## Cuándo se usan los dispositivos

La línea de tiempo de «Aparatos» tiene una fila por pinza excluida y va de 24 horas a 1 año.

- «En uso» es una media de más de 10 W entre dos lecturas, cada 5 minutos. Un uso muy corto ocupa el tramo entero.
- El color y la altura son la franja del precio de cada hora: barata, media o cara.
- Hasta 1 semana, los tramos son los medidos. En 1 mes cada marca agrupa 1 hora; en 3 meses, 6 horas; y en 6 meses y 1 año, un día. Toma el color de la franja en la que más se gastó.
- Los huecos de más de 15 minutos sin lecturas quedan en blanco.
- Los dispositivos con menos de 60 W de media en uso o de 0,1 kWh cada vez, como las luces, comparten una fila que se puede desplegar.

## Consumo fantasma

- El valor de cada día es el percentil 5 de la potencia de la casa. Solo cuentan los días terminados con más de 20 horas de lecturas.
- Se muestra la mediana de los últimos 7 días. El coste usa el precio medio de los últimos 30 días, sin ponderar por horas, porque es un gasto constante.
- Se avisa a quien recibe el gasto si 3 días seguidos superan lo normal en más de un 25 % y 10 W; como mucho, una vez cada 14 días.
- Si la casa vierte a la red no se calcula: la pinza ya no mide todo el consumo.
- Apenas incluye la nevera: los momentos más bajos del día coinciden con su motor parado.

## Asistente de aparatos

Desactivado de serie y en pruebas hasta que acierta lo suficiente en cada casa. Reconoce aparatos por la forma de su consumo: busca encendidos, los agrupa en usos, los compara con lo habitual de cada aparato y aprende de tus respuestas. El algoritmo completo está en [Cómo se identifican los aparatos](identificacion.md).

- Lee la potencia cada 10 segundos (`power_fine`) y la guarda 14 días, unos 15 MB por medidor. Si Shelly falla o limita, espera cada vez más, hasta 10 minutos.
- En el total de la casa no ve lo que gasta menos de 300 W, salvo la [nevera](identificacion.md#la-nevera), que se estima aparte. En una pinza de aparatos, desde 50 W durante 10 minutos.
- Lo confirmado, o reconocido con un 85 % o más, aparece como estimado en «En qué se va» y «Cuándo se usan».

## Histórico

| Tabla | Contenido | Tamaño aproximado por casa y año |
|---|---|---|
| `energy_samples` | Potencia y contador cada 5 minutos | 11 MB |
| `energy_hourly` | kWh por hora, con su zona e impuestos | 1 MB |
| `energy_daily` | Total de cada día cerrado, con el coste ya fijado | menos de 0,1 MB |
| `fridge_days` | Potencia media de la nevera estimada cada madrugada | menos de 0,1 MB |
| `device_hourly` | kWh por hora de cada pinza excluida del total | 1 MB |

Nada de esto se borra solo; `fridge_days` se borra con los datos del asistente. Si cambias o desconectas el medidor, sus lecturas se conservan.

Las gráficas de los avisos usan Liberation Sans (licencia SIL OFL, en `assets/fonts`).

## Ampliar

- **Canarias:** falta confirmar cómo aplica ESIOS la hora local; por eso no aparece como zona.
- **Otro país:** implementa `PriceProvider` (`src/prices/mod.rs`) y añade su zona a `ZONES`.
- **Otro canal:** implementa `Notifier` (`src/notify/mod.rs`) y añade el tipo a la tabla `notification_channels`.
