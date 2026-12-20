import { Check, Monitor, Moon, Sparkles, Sun, SunMoon } from "lucide-react";
import { useEffect, useState } from "react";

const modes = [
  { value: "light", label: "浅色", icon: Sun },
  { value: "dark", label: "深色", icon: Moon },
  { value: "system", label: "跟随系统", icon: Monitor },
];
const colors = [
  { value: "blue", label: "云蓝" },
  { value: "jade", label: "青玉" },
  { value: "violet", label: "紫藤" },
  { value: "rose", label: "蔷薇" },
  { value: "amber", label: "琥珀" },
];
function readTheme() {
  const { mode, accent, motion } = document.documentElement.dataset;
  return {
    mode: modes.find((m) => m.value === mode)?.value ?? "system",
    accent: colors.find((c) => c.value === accent)?.value ?? "blue",
    motion: motion !== "off",
  };
}
export function ThemePicker() {
  const [theme, setTheme] = useState(readTheme);
  function choose(key: keyof typeof theme, value: string) {
    document.documentElement.dataset[key] = value;
    setTheme(readTheme());
    try {
      localStorage.setItem(`nexora.${key}`, value);
    } catch {
      /* Private browsing can block storage. */
    }
  }
  useEffect(() => {
    function sync(event: StorageEvent) {
      for (const key of ["mode", "accent", "motion"]) {
        if (!event.key || event.key === `nexora.${key}`)
          document.documentElement.dataset[key] = event.newValue ?? "";
      }
      setTheme(readTheme());
    }
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, []);
  return (
    <>
      <button
        type="button"
        className="theme-trigger"
        data-theme-mode={theme.mode}
        aria-label="切换主题"
        popoverTarget="theme-panel"
        title="切换主题"
      >
        {theme.mode === "light" && (
          <span className="theme-celestial theme-sun" aria-hidden="true">
            <Sun size={23} />
          </span>
        )}
        {theme.mode === "dark" && (
          <span className="theme-celestial theme-moon" aria-hidden="true">
            <Moon size={22} />
          </span>
        )}
        {theme.mode === "system" && (
          <span className="theme-celestial theme-auto" aria-hidden="true">
            <SunMoon size={23} />
          </span>
        )}
      </button>
      <div popover="auto" id="theme-panel">
        <h2>外观设置</h2>
        <fieldset>
          <legend>显示模式</legend>
          <div className="modes">
            {modes.map(({ value, label, icon: Icon }) => (
              <button
                type="button"
                aria-pressed={value === theme.mode}
                key={value}
                onClick={() => choose("mode", value)}
              >
                <Icon size={17} />
                {label}
              </button>
            ))}
          </div>
        </fieldset>
        <fieldset>
          <legend>主题色</legend>
          <div className="swatches">
            {colors.map(({ value, label }) => (
              <button
                type="button"
                key={value}
                title={label}
                aria-label={label}
                data-accent={value}
                aria-pressed={value === theme.accent}
                onClick={() => choose("accent", value)}
              >
                {value === theme.accent && <Check size={16} />}
              </button>
            ))}
          </div>
        </fieldset>
        <div className="motion-setting">
          <label>
            <Sparkles size={16} />
            星空动效
            <input
              type="checkbox"
              checked={theme.motion}
              onChange={(event) => choose("motion", event.target.checked ? "on" : "off")}
            />
          </label>
          <p>星空动效已跟随系统关闭</p>
        </div>
      </div>
    </>
  );
}
