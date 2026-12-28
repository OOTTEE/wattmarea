# Cómo se identifican los aparatos

Wattmarea solo ve una cosa: cuántos vatios pasan por cada pinza cada 10 segundos. Con eso intenta saber qué aparato se ha encendido. Este documento explica cómo lo hace, por qué y cuándo se equivoca.

No usa redes neuronales ni servicios externos. Son reglas y estadística sencilla, que se ejecutan en tu servidor y se pueden explicar paso a paso.

## La idea en un minuto

Cada aparato deja una forma en la gráfica de potencia:

| Aparato | Su forma |
|---|---|
| Lavadora | Calienta unos 15 minutos a 2.000 W y después el tambor sube y baja la potencia sin parar, hasta el centrifugado |
| Lavavajillas | Dos calentamientos parecidos, muy separados, y casi nada en medio |
| Secadora con bomba de calor | Una hora a unos 400–500 W, unos minutos finales a unos 100 W y volteos sueltos |
| Horno | Mucha potencia; si dura, golpes regulares del termostato |
| Vitro | Muchos cambios irregulares, a veces con varios fuegos a la vez |
| Microondas | Un golpe corto a poco más de 1.000 W |

El programa busca esas formas en cinco pasos:

```mermaid
flowchart LR
  A[Lecturas<br>cada 10 s] --> B[Separar<br>sitios]
  B --> C[Buscar<br>tramos]
  C --> D[Formar<br>usos]
  D --> E[Comparar con<br>cada aparato]
  E --> F[Confianza]
  F --> G[Preguntar<br>o asignar]
  G -. tu respuesta .-> E
```

Se repite cada 5 minutos sobre las últimas 24 horas. Por eso un uso puede cambiar mientras está en marcha: con más lecturas se entiende mejor. Cuando una versión nueva cambia el algoritmo, revisa una vez los 14 días guardados y conserva tus respuestas.

## 1. Separar sitios

Cuantos menos aparatos compiten, más fácil es acertar. Se analizan por separado:

- **El total de la casa**, restando lo que ya miden otras pinzas.
- **Cada pinza con varios aparatos.** Solo compiten los que has marcado en ella, y esos dejan de buscarse en el total.

Una pinza con un solo aparato no necesita adivinar nada.

## 2. Buscar tramos

Un tramo es un rato con algo encendido. Se encuentra emparejando subidas y bajadas (método de Hart, el clásico para un solo medidor):

```
W
3100 |          ┌─────┐            sube 2.000  → empieza A
2100 |    ┌─────┘     │            sube 1.000  → empieza B
1100 |    │           └─────┐      baja 2.000  → acaba A
 100 |────┘                 └────  baja 1.000  → acaba B
```

- Solo cuentan los saltos de **300 W o más**. Por debajo hay luces, motores pequeños y la nevera.
- Cada bajada se empareja con la subida más parecida, con un margen del 20 % (mínimo 100 W).
- Si baja sin apagarse, como al reducir un fuego, el tramo sigue con lo que queda. Si lo que queda dura mucho más y gasta casi lo mismo, eran dos aparatos encendidos a la vez.
- Con más de 2 minutos sin lecturas el uso queda marcado como incompleto; con más de 15, se cierra.

**Aparatos de poca potencia.** Una secadora con bomba de calor puede no dar un salto de 300 W. En las pinzas de aparatos se busca también cualquier consumo de más de 50 W durante 10 minutos seguidos. En el total de la casa no se hace: se confundiría con todo.

## 3. Formar usos

Un aparato se enciende y se apaga muchas veces en un mismo uso. Hay que juntar sus tramos sin mezclar aparatos distintos:

| Caso | Regla |
|---|---|
| Golpes de termostato | Pausa de hasta 10 minutos y potencia parecida (diferencia de hasta el 40 %) |
| Los dos calentamientos del lavavajillas | Pausa de hasta 2 h 30 min, potencia casi igual (15 %) y más de 4 minutos cada uno |
| Dos secadoras o lavadoras seguidas | Dos tramos de más de 20 minutos, con más de 3 de pausa, son dos usos |
| Una comida o un horno | Tienen varias resistencias: sus partes que coinciden o van con menos de 10 minutos de pausa son un solo uso |
| Una resistencia del horno que suelta parece un microondas | Es del horno si está dentro de su uso y da varios golpes o cambia justo cuando cambia él |

Después se mira el final, porque el consumo alto no es todo el uso:

- **Lavadora.** Tras calentar se sigue la oscilación del motor. El tambor gira, para y cambia de sentido, así que la potencia sube y baja varias veces cada 5 minutos. El uso acaba en la caída del centrifugado o cuando el motor lleva 5 minutos parado.
- **Secadora.** Termina enfriando la ropa: de 4 a 20 minutos a menos del 40 % de su potencia. Ese final suma a favor de «secadora» y confirma que ha acabado.
- **Volteos.** Después, muchas secadoras giran el tambor un instante de vez en cuando para que la ropa no se arrugue. No alargan el uso ni cuentan como otro, tanto si son golpes cada minuto como si duran un minuto cada 10 o 15.

## 4. Comparar con cada aparato

Cada uso se resume en cinco números, sus **rasgos**:

| Rasgo | Qué distingue |
|---|---|
| Potencia media encendido | Microondas (1.200 W) de lavadora (2.000 W) |
| Minutos gastando | Microondas de horno |
| Minutos de principio a fin | Lavadora de lavavajillas, que espera entre calentamientos |
| Número de calentamientos | Horno y vitro, con muchos golpes, de lavadora |
| Oscilación posterior, en W por minuto | Lavadora, por el motor, de casi todo lo demás |

Cada aparato tiene, para cada rasgo, un valor habitual y un margen. La lavadora, por ejemplo: 2.050 W, con un margen de ×1,2. La secadora y el horno tienen dos perfiles, y cuenta el que mejor encaje: resistencia o bomba de calor, y horno largo o calentamiento breve.

Se mide **a cuántos márgenes está el uso de lo habitual**, en proporción: de 5 a 10 minutos hay la misma distancia que de 50 a 100.

### Ejemplo

Un uso de 2.000 W durante 16 minutos, con un solo calentamiento y mucha oscilación después (300 W por minuto):

| Rasgo | Distancia a lavadora | Distancia a lavavajillas |
|---|---|---|
| Potencia | 0,1 | 0,1 |
| Minutos gastando | 0,1 | 0,0 |
| Minutos de principio a fin | 0,3 | 2,6 |
| Calentamientos | 0,9 | 1,7 |
| Oscilación | 1,0 | **4,2** |
| **Suma de cuadrados** | **1,8** | **27,8** |

Gastan casi lo mismo, pero el motor lo decide: gana la lavadora con mucha diferencia.

### La cuenta

Para cada aparato se suman los cinco rasgos `i`, donde `z` es la distancia de la tabla y `s` el margen (logaritmo):

```
puntos = 0,7 × Σ −½ · (z² + ln s²)
probabilidad = e^puntos ÷ suma de e^puntos de todos los candidatos
```

- Es un clasificador bayesiano sencillo: trata cada rasgo por separado.
- El 0,7 corrige que los rasgos se parecen entre sí. Sin él, parecería más seguro de lo que está.
- **«Desconocido» siempre compite**, con márgenes muy anchos. Si nada encaja bien, gana él y no se fuerza una respuesta.

## 5. Confianza

El porcentaje no es solo el resultado de la cuenta. Se limita según lo que ya has confirmado de ese aparato:

| Ejemplos confirmados | Máximo |
|---|---|
| Ninguno | 60 % |
| 1 o 2 | 80 % |
| 3 o más | 95 % |

Lo que se recorta pasa a «desconocido». Con lecturas perdidas, el máximo baja otro 20 %.

| Confianza | Qué hace |
|---|---|
| 85 % o más | Lo asigna solo. Uno de cada diez puede preguntarse igualmente, para descubrir errores seguros |
| De 50 a 84 % | «Probable». No suma en ningún aparato hasta que lo confirmas |
| Menos de 50 % | «Sin identificar» |

Es una confianza orientativa: todavía no se ha comprobado que un 80 % acierte 8 de cada 10 veces. Para eso hacen falta muchas más respuestas.

## Cómo aprende

Cuando respondes qué era, los rasgos de ese uso se guardan como ejemplo.

- El valor habitual de cada aparato pasa a ser una media entre el de partida, que pesa como 2 ejemplos, y los tuyos. Con 5 respuestas ya mandan las tuyas.
- El margen también se ajusta: si tu lavadora siempre hace lo mismo, se estrecha.
- Se usan los 20 ejemplos más recientes, así que un aparato nuevo sustituye al viejo.
- **«Otro» enseña qué no confundir:** lo que se parezca más a ese uso que a tus ejemplos de otros aparatos tiende a «desconocido».
- Los usos con lecturas perdidas no sirven de ejemplo.

**La mejor forma de enseñarle** es `/perfilar` en Telegram: eliges el aparato, lo enciendes, y el siguiente uso queda como ejemplo. Evita encender otra cosa potente a la vez.

## Cuándo pregunta

Espera a que el uso haya terminado, y cuánto depende de lo que parezca:

| Parece | Espera desde que deja de gastar |
|---|---|
| Secadora que ya ha enfriado | 5 minutos |
| Lavadora con el motor parado | 10 minutos |
| Medio lavavajillas | 2 h 30 min, por si vuelve a calentar |
| Lo demás | 20 minutos |

Pregunta solo a la persona elegida, por usos de más de 100 Wh, hasta 3 veces al día, de 9:00 a 22:00, y empieza por lo que más gastó.

En Telegram ofrece los tres aparatos más probables; «Otro…» abre la lista completa.

## La nevera

Gasta demasiado poco para lo anterior, pero de madrugada se le nota el ritmo: su motor arranca y para toda la noche con una potencia y unos tiempos parecidos. `src/assistant/fridge.rs` la estima así:

1. Mira las lecturas de 0:00 a 8:00 y busca saltos de 20 a 200 W que se mantienen al menos 90 segundos.
2. Forma ciclos de arranque, parada y arranque: de 5 a 120 minutos en marcha y de 5 a 90 parado. Descarta los que tienen otro salto en medio, huecos sin lecturas u otro aparato reconocido a la vez.
3. Hacen falta 3 ciclos parecidos, y que sean mayoría. Si no, esa noche no da dato.
4. La potencia media, contando las paradas, se aplica a las 24 horas de ese día. Un día sin dato usa la mediana de sus últimas 7 noches válidas, de los 14 días anteriores.

No se pregunta por ella. Si una pinza ya mide la nevera, manda la pinza. No sirve en estos casos:

- **Motor inverter que no para:** no hay ritmo que buscar y no aparece.
- **Nevera y congelador aparte, o dos neveras:** los ciclos se mezclan. Puede no salir nada o salir solo uno.
- **Otro aparato con termostato toda la noche**, como un deshumidificador o una bomba de menos de 200 W, puede confundirse con ella.
- **De día** gasta algo más, por el calor y al abrir la puerta: el valor es una estimación a la baja.

## Cuándo deja de estar en pruebas

Con 20 respuestas y al menos 5 usos respondidos que se habrían asignado solos, si acertó el 90 % de estos. El acierto compara tu respuesta con lo que pensaba antes de tenerla. La página Aparatos enseña cuánto falta y qué parte del consumo tiene nombre.

## Qué se hace con el resultado

Lo confirmado, y lo reconocido con un 85 % o más, aparece en «En qué se va» y «Cuándo se usan» como **estimado**. Se descuenta del «Resto de la casa» y nunca supera lo que la pinza midió en esa hora: el total siempre cuadra.

## Cuándo se equivoca

- **Poca potencia.** En el total de la casa no ve la tele, las luces ni nada por debajo de 300 W, salvo la nevera.
- **Resistencias parecidas.** Un hervidor, un fuego y un termo son casi iguales; solo ayuda la duración.
- **Un hervidor mientras cocinas** puede acabar dentro de la comida.
- **Dos aparatos encendidos a la vez** en la misma lectura pueden parecer uno.
- **Aparatos raros.** Los valores de partida son orientativos: hasta tener tus ejemplos, un modelo poco común puede salir como «desconocido».
- **Shelly tarda.** La nube solo envía un dato nuevo cuando el consumo cambia, unos 10 segundos después. Un golpe más corto puede no verse.

Lo que más mejora el resultado es separar aparatos en pinzas distintas; después, responder a las preguntas.

El factor de potencia, que distingue motores de resistencias, se guarda cuando Shelly lo da, pero todavía no se usa.

## Dónde está en el código

| Paso | Función |
|---|---|
| Separar sitios | `split`, en `src/assistant/mod.rs` |
| Tramos | `heats` y `quiet_runs`, en `src/assistant/detect.rs` |
| Usos | `cycles` y `join`, en `detect.rs`; `join_cooking` e `is_element`, en `mod.rs` |
| Motor y final | `motion`, `motor` y `cooled`, en `detect.rs` |
| Rasgos, perfiles y confianza | `features`, `PRIORS` y `classify`, en `src/assistant/classify.rs` |
| Espera, preguntas y respuestas | `patience`, `ask` y `press`, en `mod.rs` |
| Reparto del gasto | `src/assistant/known.rs` |

Si cambias la detección o la clasificación, sube `VERSION` (`mod.rs`) para que se revise lo guardado.

Los umbrales son constantes con su motivo al principio de cada fichero. Para añadir un aparato: una línea en `PRIORS`, su nombre en `name` (`mod.rs`) y en `APPLIANCES` (`web/src/api.ts`), y una prueba con su forma.
