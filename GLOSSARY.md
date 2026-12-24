# P1 Logger

Reads a Dutch smart meter through its P1 port and records what a household takes from and delivers to the grid.

## Meter

**Telegram**:
One complete DSMR5 message from the meter, sent about once per second and closed by a checksum.
_Avoid_: Message, packet, frame

**OBIS code**:
The identifier in front of each value in a telegram that says what the value measures, such as `1-0:1.7.0` for import power.
_Avoid_: Field name, key

**Import**:
Energy or power taken from the grid.
_Avoid_: Consumption, usage

**Export**:
Energy or power delivered to the grid.
_Avoid_: Production, generation, feed-in

**T1 / T2**:
The meter's two tariff registers for electricity: T1 is low (off-peak), T2 is normal (peak).
_Avoid_: Night/day tariff

**Register**:
A cumulative counter in the meter that only goes up, such as import T1 or gas. Usage is the difference between two register values.
_Avoid_: Total, meter reading

**Gas capture**:
A gas register value with the gas meter's own timestamp, taken about every five minutes and repeated in each telegram until the next one.
_Avoid_: Gas reading, gas update

## Recorded data

**Reading**:
One value from one telegram with its type and timestamp, whether power or a register.
_Avoid_: Measurement, sample, record

**Day-file**:
The raw readings of one UTC calendar day.
_Avoid_: Raw database, log file

**Bucket**:
A fixed-length, UTC-aligned time window that readings are summarised into, named by its start.
_Avoid_: Interval, slot

**Net power**:
Import minus export at one moment, in watts. Positive means taking from the grid, negative means delivering to it.
_Avoid_: Consumption, usage, balance

## Energy use and cost

**Surplus**:
The power being exported at this moment, and so available for own use. Its opposite is a **shortage**.
_Avoid_: Excess, overproduction

**Tariff period**:
A range of whole local days during which one set of contract prices applies.
_Avoid_: Contract, tariff (which means T1 or T2)

**Net metering**:
The Dutch billing rule (_salderen_) that offsets exported energy against imported energy.
_Avoid_: Netting (which means computing net power)
