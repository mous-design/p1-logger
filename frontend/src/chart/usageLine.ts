// Electricity and gas arrive as one point per bucket (5 minutes or an hour,
// see deltas.ts): what the register advanced since the previous bucket.
// That's all the meter tells us -- not how the usage was spread across the
// bucket. So the points are what the chart is about; the thin straight line
// between them is only there to guide the eye, since loose dots are hard to
// follow. Deliberately straight: a smooth curve would invent a course
// between the points, and a step would claim the usage was flat across the
// bucket.

/** Line props for a usage series: visible dots, joined by a thin line. */
export function usageLineProps(color: string) {
  return {
    type: "linear",
    stroke: color,
    strokeWidth: 1,
    strokeOpacity: 0.5,
    dot: { r: 2, strokeWidth: 0, fill: color },
  } as const;
}
