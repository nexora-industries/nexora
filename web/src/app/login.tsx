import { useMutation, useQuery } from "@tanstack/react-query";
import { ArrowRight, Eye, EyeOff, LockKeyhole, Sparkles, UserRound } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Brand, Feedback, field } from "../components/common";
import { Button } from "../components/ui/button";
import { type ApiFailure, api, cache } from "../lib/api";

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

type Credentials = { username: string; password: string };
type TenantChoice = { id: string; code: string; name: string };

export function Login() {
  const [visible, show] = useState(false);
  const navigate = useNavigate();
  const [oidcError, setOidcError] = useState("");
  const [oidcBusy, setOidcBusy] = useState(false);
  const [tenantChoices, setTenantChoices] = useState<TenantChoice[]>([]);
  const [credentials, setCredentials] = useState<Credentials | null>(null);
  const callbackHandled = useRef(false);
  const oidcConfig = useQuery({
    queryKey: ["oidc-config"],
    queryFn: async () => (await api.GET("/api/v1/sessions/oidc/config")).data,
  });
  const login = useMutation({
    mutationFn: async (input: Credentials & { tenant?: string }) => {
      await api.POST("/api/v1/sessions", {
        body: {
          username: input.username,
          password: input.password,
          ...(input.tenant ? { tenant: input.tenant } : {}),
        },
      });
      await cache.invalidateQueries({ queryKey: ["me"] });
    },
    onSuccess: () => {
      setTenantChoices([]);
      setCredentials(null);
    },
    onError: (error) => {
      const failure = error as ApiFailure;
      if (failure.code === "tenant_required") {
        const detail = failure.detail as { tenants?: TenantChoice[] } | undefined;
        setTenantChoices(detail?.tenants ?? []);
      } else {
        setTenantChoices([]);
      }
    },
  });
  const tenantRequired = (login.error as ApiFailure | null)?.code === "tenant_required";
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
            const data = new FormData(e.currentTarget);
            const next = { username: field(data, "username"), password: field(data, "password") };
            setCredentials(next);
            setTenantChoices([]);
            login.mutate(next);
          }}
        >
          <div className="login-card-stars" aria-hidden="true">
            <span className="login-card-star sky-twinkle" />
            <span className="login-card-star sky-twinkle" />
            <span className="login-card-star sky-twinkle" />
            <span className="login-card-star sky-twinkle" />
            <span className="login-card-shooting-star" />
          </div>
          <div className="login-form-kicker">
            <Sparkles size={14} />
            <span>星空工作空间</span>
          </div>
          <h1>登录天枢</h1>
          <p className="muted">使用账号和密码进入你的工作空间</p>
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
          {tenantChoices.length > 0 ? (
            <div className="mt-3">
              <p className="muted text-sm">该账号关联多个租户，请选择要进入的租户</p>
              <div className="mt-2 flex flex-col gap-2">
                {tenantChoices.map((tenant) => (
                  <Button
                    key={tenant.id}
                    type="button"
                    variant="outline"
                    className="login-tenant-choice w-full"
                    disabled={login.isPending}
                    onClick={() => {
                      if (credentials) login.mutate({ ...credentials, tenant: tenant.code });
                    }}
                  >
                    {tenant.name}
                    <span className="muted text-xs">{tenant.code}</span>
                  </Button>
                ))}
              </div>
            </div>
          ) : (
            <Feedback error={tenantRequired ? null : login.error} />
          )}
          {oidcError && <p className="negative text-sm">{oidcError}</p>}
          {oidcBusy && <p className="muted text-sm">正在完成 OIDC 登录…</p>}
          <Button type="submit" className="login-submit w-full mt-3" disabled={login.isPending}>
            {login.isPending ? "正在登录…" : "登录"} <ArrowRight size={17} />
          </Button>
          {oidcConfig.data?.enabled && (
            <Button
              type="button"
              variant="outline"
              className="login-oidc w-full mt-2"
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
