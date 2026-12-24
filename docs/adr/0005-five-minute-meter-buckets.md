# Store registers per five minutes and derive coarser views

Register aggregates have one resolution, five minutes, because that is how often the gas meter reports a new value; finer gas buckets would only repeat it. Electricity uses the same size so both share one shape. Hourly values are derived when queried, by taking the last bucket of each hour, instead of being stored in tables of their own.

Power is stored per minute and per day. There is no hourly power table: a day or week needs the minute detail, and a month or longer reads well per day.
