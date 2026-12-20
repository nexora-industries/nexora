import type { CSSProperties } from "react";
import "./sky.css";

// Fixed star positions keep the field stable across session refreshes.
const stars = Array.from({ length: 140 }, (_, i) => ({
  x: ((i + 1) * 139.17 + i * i * 6.23) % 520,
  y: ((i + 2) * 249.73 + i * i * 1.41) % 410,
  radius: i % 13 === 0 ? 1.45 : i % 5 === 0 ? 1 : 0.65,
  opacity: 0.2 + ((i * 37) % 67) / 100,
}));

export function Starfield() {
  return (
    <svg className="starfield" aria-hidden="true" width="100%" height="100%">
      <defs>
        <pattern width="520" height="410" patternUnits="userSpaceOnUse" id="stardust">
          {stars.map(({ x, y, radius, opacity }) => (
            <circle key={x} cx={x} cy={y} r={radius} opacity={opacity} fill="currentColor" />
          ))}
        </pattern>
      </defs>
      <rect width="100%" height="100%" fill="url(#stardust)" />
      {/* Keep the repeating texture static. Only a few foreground points twinkle. */}
      {stars.slice(0, 24).map(({ x, y }, i) => (
        <circle
          className="sky-twinkle"
          key={x}
          cx={`${x / 5.2}%`}
          cy={`${y / 4.1}%`}
          r={1 + (i % 3) * 0.3}
          fill="var(--sky-star)"
          opacity=".45"
          style={{ animationDelay: `-${i * 0.79}s` }}
        />
      ))}
    </svg>
  );
}

// 摇光 → 开阳 → 玉衡 → 天权 → 天玑 → 天璇 → 天枢, then close the bowl at 天权.
const dipper = [
  [65, 222],
  [147, 146],
  [229, 148],
  [321, 173],
  [347, 249],
  [496, 208],
  [471, 101],
];
const route = [...dipper, dipper[3]];
const path = `M${route.map(([x, y]) => `${x} ${y}`).join(" L")}`;

// The line and each flare share the same normalized distance along the path.
const distances = [0];
for (let i = 1; i < route.length; i++) {
  const [x, y] = route[i];
  const [prevX, prevY] = route[i - 1];
  distances.push(distances[i - 1] + Math.hypot(x - prevX, y - prevY));
}
const arrivals = distances.map((distance) => distance / distances[distances.length - 1]);
const ticks = Array.from({ length: 120 }, (_, i) => i * 3);

function StarChart() {
  return (
    <g stroke="currentColor" strokeWidth=".8">
      <g opacity=".23">
        <g className="sky-dial">
          <circle cx="300" cy="185" r="162" />
          <circle cx="300" cy="185" r="207" strokeDasharray="2 7" />
          {ticks.map((angle) => (
            <path
              key={angle}
              transform={`rotate(${angle} 300 185)`}
              d={angle % 30 ? "M300 28v3" : "M300 28v10"}
            />
          ))}
        </g>
        <path d="M300 -18V389M38 185H566" strokeDasharray="2 7" />
      </g>
      <g transform="rotate(-19 300 185)">
        <ellipse cx="300" cy="185" rx="313" ry="99" opacity=".32" />
        <ellipse
          className="sky-orbit-light"
          cx="300"
          cy="185"
          rx="313"
          ry="99"
          pathLength="1"
          strokeLinecap="round"
          opacity="0"
          strokeDasharray=".002 .998"
          strokeWidth="3"
        />
      </g>
      <path d="M-160 311Q200 16 709 170" strokeDasharray="4 7" opacity=".25" />
      <path d="M496 208L432 -65" strokeDasharray="4 6" opacity=".5" />
      <g fill="currentColor" stroke="none">
        <circle cx="300" cy="23" r="2" />
        <circle cx="300" cy="347" r="2" />
        <circle cx="138" cy="185" r="2.4" />
        <circle cx="462" cy="185" r="2.4" />
      </g>
    </g>
  );
}

export function Dipper() {
  return (
    <svg className="dipper" aria-hidden="true" viewBox="0 0 600 370" fill="none">
      <defs>
        <radialGradient id="glow">
          <stop stopColor="var(--sky-star)" />
          <stop offset=".12" stopColor="var(--sky-glow)" stopOpacity=".85" />
          <stop offset=".3" stopColor="var(--sky-glow)" stopOpacity=".38" />
          <stop offset="1" stopColor="var(--sky-glow)" stopOpacity="0" />
        </radialGradient>
        <path
          id="glint"
          fill="var(--sky-star)"
          d="M-16 0C-2 -1 -1 -2 0 -21C1 -2 2 -1 16 0C2 1 1 2 0 21C-1 2 -2 1 -16 0"
        />
        <path id="dipper-line" d={path} pathLength="1" />
      </defs>
      <StarChart />
      <g stroke="var(--sky-line)" strokeWidth="1.35" strokeLinejoin="round">
        <use href="#dipper-line" opacity=".18" />
        <use href="#dipper-line" className="sky-trace" opacity=".82" />
        <use
          href="#dipper-line"
          className="sky-trail"
          opacity="0"
          stroke="var(--sky-trail)"
          strokeWidth="2.2"
        />
      </g>
      <g className="sky-spark" opacity="0" style={{ offsetPath: `path("${path}")` }}>
        <circle r="20" fill="url(#glow)" />
        <circle r="2.7" fill="var(--sky-star)" />
      </g>
      {dipper.map(([x, y], i) => (
        <g
          key={x}
          transform={`translate(${x} ${y})`}
          style={{ "--arrival": arrivals[i] } as CSSProperties}
        >
          {i === 6 && (
            <g stroke="currentColor">
              <circle r="21" opacity=".55" />
              <circle className="sky-reticle" r="32" strokeDasharray="1 5" opacity=".7" />
              <circle
                className="sky-ripple"
                r="22"
                strokeWidth="1"
                opacity="0"
                vectorEffect="non-scaling-stroke"
              />
            </g>
          )}
          <g transform={`scale(${i === 6 ? 1.9 : i === 3 ? 0.72 : 1})`}>
            <g className="sky-star">
              <circle className="sky-halo" r="25" fill="url(#glow)" />
              <g className="sky-flare">
                <use
                  href="#glint"
                  opacity={i === 6 ? 1 : 0.52}
                  transform={i === 6 ? undefined : "scale(.62)"}
                />
                <circle r="4.4" fill="var(--sky-star)" />
              </g>
            </g>
          </g>
        </g>
      ))}
      <g className="star-label" fill="var(--sky-star)">
        <text x="516" y="98" fontSize="18" letterSpacing="4">
          天枢
        </text>
        <text x="516" y="116" fontSize="10" letterSpacing="2">
          DUBHE
        </text>
      </g>
    </svg>
  );
}
