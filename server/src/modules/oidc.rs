use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde_json::Value;
use sha2::Sha256;
use std::env;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) struct OidcIdentity {
    pub tenant_code: String,
    pub username: String,
}

pub(super) struct OidcAuthConfig {
    pub authorization_endpoint: String,
    pub client_id: String,
    pub redirect_uri: String,
}

fn env_optional(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn decode(value: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(value).ok()
}

fn env_required(name: &str) -> Result<String, &'static str> {
    env_optional(name).ok_or("OIDC 未配置")
}

pub(super) fn authorization_config() -> Option<OidcAuthConfig> {
    Some(OidcAuthConfig {
        authorization_endpoint: env_optional("NEXORA_OIDC_AUTH_ENDPOINT")?,
        client_id: env_optional("NEXORA_OIDC_CLIENT_ID")?,
        redirect_uri: env_optional("NEXORA_OIDC_REDIRECT_URI")?,
    })
}

fn verify_rs256(jwks: &Value, kid: Option<&str>, message: &[u8], signature: &[u8]) -> bool {
    let Some(keys) = jwks.get("keys").and_then(Value::as_array) else {
        return false;
    };
    for key in keys {
        if key.get("kty").and_then(Value::as_str) != Some("RSA") {
            continue;
        }
        let key_id = key.get("kid").and_then(Value::as_str);
        if kid.is_some() && key_id != kid {
            continue;
        }
        let Some(n) = key.get("n").and_then(Value::as_str).and_then(decode) else {
            continue;
        };
        let Some(e) = key.get("e").and_then(Value::as_str).and_then(decode) else {
            continue;
        };
        let public = RsaPublicKeyComponents { n: &n, e: &e };
        if public
            .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
            .is_ok()
        {
            return true;
        }
    }
    false
}

pub(super) fn verify_id_token(
    token: &str,
    expected_nonce: Option<&str>,
) -> Result<OidcIdentity, &'static str> {
    let issuer = env_required("NEXORA_OIDC_ISSUER")?;
    let audience = env_required("NEXORA_OIDC_AUDIENCE")?;
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err("令牌格式无效");
    }
    let header_bytes = decode(parts[0]).ok_or("令牌格式无效")?;
    let payload_bytes = decode(parts[1]).ok_or("令牌格式无效")?;
    let signature = decode(parts[2]).ok_or("令牌格式无效")?;
    let header: Value = serde_json::from_slice(&header_bytes).map_err(|_| "令牌格式无效")?;
    let claims: Value = serde_json::from_slice(&payload_bytes).map_err(|_| "令牌格式无效")?;
    let algorithm = header
        .get("alg")
        .and_then(Value::as_str)
        .ok_or("令牌格式无效")?;
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let valid = match algorithm {
        "HS256" => {
            let secret = env_required("NEXORA_OIDC_HS256_SECRET")?;
            let mut mac =
                Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| "OIDC 未配置")?;
            mac.update(signing_input.as_bytes());
            mac.verify_slice(&signature).is_ok()
        }
        "RS256" => {
            let jwks_text = match env::var("NEXORA_OIDC_JWKS") {
                Ok(value) if !value.trim().is_empty() => value,
                _ => {
                    let path = env::var("NEXORA_OIDC_JWKS_FILE").map_err(|_| "OIDC 未配置")?;
                    std::fs::read_to_string(path).map_err(|_| "OIDC 公钥配置无效")?
                }
            };
            let jwks: Value = serde_json::from_str(&jwks_text).map_err(|_| "OIDC 公钥配置无效")?;
            let kid = header.get("kid").and_then(Value::as_str);
            verify_rs256(&jwks, kid, signing_input.as_bytes(), &signature)
        }
        _ => return Err("不支持的签名算法"),
    };
    if !valid {
        return Err("签名校验失败");
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "令牌校验失败")?
        .as_secs() as i64;
    if claims.get("iss").and_then(Value::as_str) != Some(issuer.as_str()) {
        return Err("签发方不匹配");
    }
    let audience_ok = match claims.get("aud") {
        Some(Value::String(value)) => value == &audience,
        Some(Value::Array(values)) => values.iter().any(|value| value.as_str() == Some(&audience)),
        _ => false,
    };
    if !audience_ok {
        return Err("受众不匹配");
    }
    let exp = claims
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or("令牌缺少有效期")?;
    if exp <= now {
        return Err("令牌已过期");
    }
    if let Some(nbf) = claims.get("nbf").and_then(Value::as_i64)
        && nbf > now + 30
    {
        return Err("令牌尚未生效");
    }
    if let Some(expected) = expected_nonce
        && claims.get("nonce").and_then(Value::as_str) != Some(expected)
    {
        return Err("令牌 nonce 不匹配");
    }
    let tenant_claim = env::var("NEXORA_OIDC_TENANT_CLAIM")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "nexora_tenant".into());
    let tenant_code = claims
        .get(&tenant_claim)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or("令牌缺少租户信息")?
        .to_owned();
    let username = claims
        .get("email")
        .and_then(Value::as_str)
        .or_else(|| claims.get("preferred_username").and_then(Value::as_str))
        .or_else(|| claims.get("sub").and_then(Value::as_str))
        .filter(|value| !value.trim().is_empty())
        .ok_or("令牌缺少身份信息")?
        .to_owned();
    Ok(OidcIdentity {
        tenant_code,
        username,
    })
}

pub(super) async fn exchange_code(
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<String, &'static str> {
    let token_endpoint = env_required("NEXORA_OIDC_TOKEN_ENDPOINT")?;
    let client_id = env_required("NEXORA_OIDC_CLIENT_ID")?;
    let mut form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code.to_owned()),
        ("redirect_uri", redirect_uri.to_owned()),
        ("client_id", client_id),
        ("code_verifier", verifier.to_owned()),
    ];
    if let Some(secret) = env_optional("NEXORA_OIDC_CLIENT_SECRET") {
        form.push(("client_secret", secret));
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "OIDC 令牌请求失败")?;
    let response = client
        .post(token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|_| "OIDC 令牌请求失败")?;
    if !response.status().is_success() {
        return Err("OIDC 授权码交换失败");
    }
    let body: Value = response.json().await.map_err(|_| "OIDC 响应格式无效")?;
    body.get("id_token")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or("OIDC 响应缺少 id_token")
}
