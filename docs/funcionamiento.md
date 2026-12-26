# Cómo funciona Wattmarea

Detalle de los cálculos, los datos que se guardan y cómo ampliarlo. Para instalar y configurar, mira el [README](../README.md).

## Precio y coste

- El PVPC viene de ESIOS (Red Eléctrica), con apiDatos como reserva para la Península. Los precios de mañana se buscan desde las 20:15, hora de Madrid. Los de días pasados se descargan la primera vez que se abren y quedan en la base de datos. Antes del 1 de junio de 2021 el PVPC era otra tarifa y no se muestra.
- Precio final = PVPC × (1 + impuesto eléctrico) × (1 + IVA). Los porcentajes se editan en Ajustes y se aplican también a los precios de fechas pasadas, aunque entonces fueran otros.
- El consumo sale de la diferencia del contador cada 5 minutos. Los huecos de más de 15 minutos se reparten por horas y se marcan como estimados.
- Las franjas dividen en tres partes iguales la distancia entre el precio mínimo y el máximo del día. Si todas las horas cuestan lo mismo, todas son «media».
- No incluye potencia contratada ni alquiler del contador: no sustituye a la factura.

## Envío a Shelly y lecturas

- El precio se envía en €/kWh al cambiar la hora. Shelly admite como máximo una actualización por minuto; el último intento se guarda en la base de datos para respetarlo también tras un reinicio.
- Las pinzas se leen cada 5 minutos de la nube de Shelly. Toda pinza suma al total, salvo las excluidas, cuyo consumo se resta del «Resto de la casa». Cambiarlo cuenta desde ese momento y no altera el histórico.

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

## Asistente de aparatos (en pruebas)

Desactivado por defecto; se activa en Ajustes. Reconoce lavadora, secadora, lavavajillas, horno, vitro, microondas, secador de pelo, termo y aire por la forma de su consumo. En el total de la casa no ve lo que gasta menos de 300 W, como la nevera; en una pinza de aparatos, desde 50 W durante 10 minutos.

1. **Lecturas** (`power_fine`): potencia cada 10 segundos, 14 días (unos 15 MB por medidor). Shelly solo envía datos nuevos cuando el consumo cambia. Si falla o limita, se espera cada vez más, hasta 10 minutos.
2. **Detección** (`src/assistant/detect.rs`): empareja subidas y bajadas de potencia y junta los tramos del mismo uso. Resta lo que ya miden otras pinzas; una pinza con varios aparatos se analiza aparte. Tras calentar, sigue la oscilación del motor de la lavadora hasta el final del centrifugado, y no pregunta hasta entonces. Un posible lavavajillas espera a su segundo calentamiento.
3. **Clasificación** (`src/assistant/classify.rs`): compara potencia, duración, calentamientos y oscilación posterior con valores orientativos y con tus ejemplos. «Desconocido» siempre compite.
4. **Aprendizaje:** respondes en el Panel o por Telegram, o avisas antes con `/perfilar`.
5. **Reparto** (`src/assistant/known.rs`): lo confirmado, o reconocido con un 85 % o más, aparece en «Por dispositivos» y «Cuándo se usan» como estimado. Se resta del resto de la casa y nunca supera lo medido en cada hora.

La confianza se limita según los ejemplos confirmados de cada aparato: 60 % sin ninguno, 80 % con uno o dos y 95 % desde tres. Desde el 85 % se asigna solo, y uno de cada diez se pregunta igualmente. Las preguntas van solo a la persona elegida: hasta 3 al día, de 9:00 a 22:00, y caducan en 24 horas.

## Histórico

| Tabla | Contenido | Tamaño aproximado por casa y año |
|---|---|---|
| `energy_samples` | Potencia y contador cada 5 minutos | 11 MB |
| `energy_hourly` | kWh por hora, con su zona e impuestos | 1 MB |
| `energy_daily` | Total de cada día cerrado, con el coste ya fijado | menos de 0,1 MB |
| `device_hourly` | kWh por hora de cada pinza excluida del total | 1 MB |

Nada de esto se borra. Si cambias o desconectas el medidor, sus lecturas se conservan.

Las gráficas de los avisos usan Liberation Sans (licencia SIL OFL, en `assets/fonts`).

## Ampliar

- **Canarias:** falta confirmar cómo aplica ESIOS la hora local; por eso no aparece como zona.
- **Otro país:** implementa `PriceProvider` (`src/prices/mod.rs`) y añade su zona a `ZONES`.
- **Otro canal:** implementa `Notifier` (`src/notify/mod.rs`) y añade el tipo a la tabla `notification_channels`.
