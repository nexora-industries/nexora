import { useMutation, useQuery } from "@tanstack/react-query";
import { ArrowRight, Building2, Eye, EyeOff, LockKeyhole, UserRound } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Brand, Feedback, field } from "../components/common";
import { Button } from "../components/ui/button";
import { api, cache } from "../lib/api";

import { Dipper, Starfield } from "./sky";
import { ThemePicker } from "./theme";

function base64Url(bytes: Uint8Array) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function randomToken(bytes = 32) {
  return base64Url(crypto.getRandomValues(new Uint8Array(bytes)));
}

export function Login() {
  const [visible, show] = useState(false);
  const navigate = useNavigate();
  const [oidcError, setOidcError] = useState("");
  const [oidcBusy, setOidcBusy] = useState(false);
  const callbackHandled = useRef(false);
  const oidcConfig = useQuery({
    queryKey: ["oidc-config"],
    queryFn: async () => (await api.GET("/api/v1/sessions/oidc/config")).data,
  });
  const login = useMutation({
    mutationFn: async (d: FormData) => {
      await api.POST("/api/v1/sessions", {
        body: {
          tenant: field(d, "tenant"),
          username: field(d, "username"),
          password: field(d, "password"),
        },
      });
      await cache.invalidateQueries({ queryKey: ["me"] });
    },
  });
  useEffect(() => {
    if (window.location.pathname !== "/oidc/callback" || callbackHandled.current) return;
    callbackHandled.current = true;
    const params = new URLSearchParams(window.location.search);
    const fail = (message: string) => {
      setOidcError(message);
      setOidcBusy(false);
      navigate("/", { replace: true });
    };
    if (params.get("error")) {
      fail(params.get("error_description") ?? "OIDC 登录被取消");
      return;
    }
    const code = params.get("code");
    const state = params.get("state");
    const stored = sessionStorage.getItem("nexora.oidc");
    sessionStorage.removeItem("nexora.oidc");
    if (!code || !state || !stored) {
      fail("OIDC 回调缺少授权码或状态");
      return;
    }
    let verifier = "";
    let nonce = "";
    try {
      const pending = JSON.parse(stored) as { state?: string; verifier?: string; nonce?: string };
      if (pending.state !== state || !pending.verifier) throw new Error("state");
      verifier = pending.verifier;
      nonce = pending.nonce ?? "";
    } catch {
      fail("OIDC 登录状态已失效，请重新登录");
      return;
    }
    setOidcBusy(true);
    void api
      .POST("/api/v1/sessions/oidc/callback", {
        body: { code, code_verifier: verifier, nonce },
      })
      .then(async () => {
        await cache.invalidateQueries({ queryKey: ["me"] });
        navigate("/", { replace: true });
      })
      .catch(() => fail("OIDC 登录失败，请重试或使用密码登录"));
  }, [navigate]);
  async function startOidc() {
    const config = oidcConfig.data;
    if (
      !config?.enabled ||
      !config.authorization_endpoint ||
      !config.client_id ||
      !config.redirect_uri
    ) {
      setOidcError("OIDC 未配置");
      return;
    }
    try {
      const verifier = randomToken(48);
      const challenge = base64Url(
        new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier))),
      );
      const state = randomToken(24);
      const nonce = randomToken(24);
      sessionStorage.setItem("nexora.oidc", JSON.stringify({ state, verifier, nonce }));
      const url = new URL(config.authorization_endpoint);
      url.searchParams.set("response_type", "code");
      url.searchParams.set("client_id", config.client_id);
      url.searchParams.set("redirect_uri", config.redirect_uri);
      url.searchParams.set("scope", config.scope ?? "openid email profile");
      url.searchParams.set("state", state);
      url.searchParams.set("nonce", nonce);
      url.searchParams.set("code_challenge", challenge);
      url.searchParams.set("code_challenge_method", "S256");
      window.location.assign(url.toString());
    } catch {
      setOidcError("无法发起 OIDC 登录");
    }
  }
  return (
    <div className="login sky">
      <Starfield />
      <div className="login-top">
        <Brand />
        <ThemePicker />
      </div>
      <div className="login-body">
        <section className="slogan">
          <Dipper />
          <h2>众智协同，万事有序。</h2>
          <p>Many Minds. One Mission.</p>
        </section>
        <form
          className="login-form"
          onSubmit={(e) => {
            e.preventDefault();
            login.mutate(new FormData(e.currentTarget));
          }}
        >
          <h1>登录天枢</h1>
          <p className="muted">使用租户账号进入你的工作空间</p>
          <label>
            租户标识
            <div className="inputIcon">
              <Building2 />
              <input name="tenant" required autoComplete="organization" placeholder="请输入租户标识" />
            </div>
          </label>
          <label>
            账号
            <div className="inputIcon">
              <UserRound />
              <input name="username" required autoComplete="username" placeholder="请输入账号" />
            </div>
          </label>
          <label htmlFor="password">密码</label>
          <div className="inputIcon">
            <LockKeyhole />
            <input
              id="password"
              name="password"
              required
              autoComplete="current-password"
              type={visible ? "text" : "password"}
              placeholder="请输入密码"
            />
            <Button
              variant="ghost"
              type="button"
              aria-label={visible ? "隐藏密码" : "显示密码"}
              onClick={() => show(!visible)}
            >
              {visible ? <EyeOff size={18} /> : <Eye size={18} />}
            </Button>
          </div>
          <Feedback error={login.error} />
          {oidcError && <p className="negative text-sm">{oidcError}</p>}
          {oidcBusy && <p className="muted text-sm">正在完成 OIDC 登录…</p>}
          <Button type="submit" className="w-full mt-3" disabled={login.isPending}>
            {login.isPending ? "正在登录…" : "登录"} <ArrowRight size={17} />
          </Button>
          {oidcConfig.data?.enabled && (
            <Button
              type="button"
              variant="outline"
              className="w-full mt-2"
              onClick={() => void startOidc()}
            >
              使用 OIDC 登录
            </Button>
          )}
        </form>
      </div>
    </div>
  );
}
