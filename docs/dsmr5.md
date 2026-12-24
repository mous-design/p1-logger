# DSMR5 telegrams

What the parser has to know about the meter's output. Observations come from one three-phase ISKRA meter (`ISK5\2M550T-1013`); other models may behave differently.

## Example

From the [test fixture](../tests/fixtures/sample_telegrams.txt), with synthetic register values:

```
/ISK5\2M550T-1013

1-3:0.2.8(50)
0-0:1.0.0(260105100000W)
1-0:1.8.1(001000.000*kWh)
1-0:1.8.2(001500.000*kWh)
1-0:2.8.1(002000.000*kWh)
1-0:2.8.2(002500.000*kWh)
1-0:1.7.0(00.500*kW)
1-0:2.7.0(00.000*kW)
1-0:21.7.0(00.083*kW)
1-0:41.7.0(00.100*kW)
1-0:61.7.0(00.000*kW)
1-0:22.7.0(00.000*kW)
1-0:42.7.0(00.000*kW)
1-0:62.7.0(01.691*kW)
0-1:24.2.1(260105095900W)(07700.000*m3)
!58B4
```

## OBIS codes

| Code | Reading type | Meaning |
|---|---|---|
| `0-0:1.0.0` | | Telegram timestamp |
| `1-0:1.8.1`, `1-0:1.8.2` | `E-import-T1`, `E-import-T2` | Import registers |
| `1-0:2.8.1`, `1-0:2.8.2` | `E-export-T1`, `E-export-T2` | Export registers |
| `1-0:1.7.0`, `1-0:2.7.0` | `P-import`, `P-export` | Total power |
| `1-0:21.7.0`, `1-0:41.7.0`, `1-0:61.7.0` | `P-L1-import`, `P-L2-import`, `P-L3-import` | Import power per phase |
| `1-0:22.7.0`, `1-0:42.7.0`, `1-0:62.7.0` | `P-L1-export`, `P-L2-export`, `P-L3-export` | Export power per phase |
| `0-1:24.2.1` | `G-import` | Gas register, with its own timestamp |

All other codes, and codes with an empty value, are ignored.

## Format rules

- **Checksum:** the four hex digits after `!` are a CRC16/ARC over everything from `/` up to and including `!`. A telegram that fails the check is rejected whole.
- **Order:** the P1 Companion Standard doesn't guarantee the order of OBIS codes. The parser therefore makes two passes: one to find the telegram timestamp, one to read the values.
- **Timestamps:** `YYMMDDhhmmssX` is local time. `X` is the UTC offset itself: `S` is summer time (UTC+2), `W` is winter time (UTC+1).
- **Decimals:** three is common but not guaranteed. Some larger gas meters send two.
- **Gas:** the gas meter sends its register to the electricity meter over wireless M-Bus, so gas needs no extra hardware.

## Observed quirks

### Phases that differ in direction

With a single-phase solar inverter on a three-phase connection, one phase can export while the others import.

### Import and export power at the same time

In about 1 in 86,400 telegrams, total import and total export are both above zero. In one example the phases were 43 W import, 44 W import and 83 W export. That should give 4 W import, but the meter reported 2 W import and 2 W export.

The cause isn't confirmed. It is too rare to be how the meter normally adds up phases, because phases differ in direction almost constantly while the sun shines. The totals and the phase values may be rounded or sampled separately.

### Skipped and doubled seconds

About 0.1% of seconds have no telegram. This remained after all known software and hardware problems were fixed, so it appears to come from the meter.

Sometimes two different telegrams carry the same timestamp while a neighbouring second is empty. In a five-day sample, 10 of 560 missing seconds had such a double next to them. [Aggregation](aggregation.md#power-and-electricity) has to handle these doubles.
