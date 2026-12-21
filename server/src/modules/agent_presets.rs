//! 平台预置助手（docs/16 第 1、2.3 节）。
//!
//! 租户首次打开智能体库时按需安装两份平台版本（通用助手、字段编辑助手）。
//! 它们进入同一套 `agents / agent_versions / agent_bindings / agent_runs` 机制，
//! 没有独立的运行或工具权限路径；项目安装也必须通过显式项目授权。

use super::*;
use serde_json::json;

pub(crate) struct PresetDef {
    name: &'static str,
    description: &'static str,
    prompt: &'static str,
    tools: &'static [&'static str],
}

pub(crate) const PRESETS: [PresetDef; 2] = [
    PresetDef {
        name: "预置 · 通用助手",
        description: "平台预置的通用对话助手，只依据本次获准的只读资料给出建议。",
        prompt: "你是天枢的通用助手。只依据本次会话选定的可读资料回答，不假设拥有未授权资源；给出可执行建议，重要修改须由用户确认。",
        tools: &["read_record"],
    },
    PresetDef {
        name: "预置 · 字段编辑助手",
        description: "平台预置的字段编辑助手，只通过字段读写工具操作当前记录的一个 HTML 字段。",
        prompt: "你负责编辑单条记录的一个 HTML 字段，只通过字段读写工具操作，不挂载或修改整个项目目录。",
        tools: &[],
    },
];

/// 每个租户只安装一次预置版本。安装幂等；不覆盖同名的用户自建智能体。
pub(crate) async fn ensure_presets(tx: &mut Tx) -> Result<()> {
    let ready: bool =
        sqlx::query_scalar("SELECT preset_agents_seeded FROM tenants WHERE id=current_tenant()")
            .fetch_one(&mut **tx)
            .await?;
    if ready {
        return Ok(());
    }
    for preset in &PRESETS {
        let spec = json!({
            "prompt": preset.prompt,
            "tools": preset.tools,
            "capabilities": ["record.read"],
            "limits": {"max_tokens": 20000, "max_cost": 2.0, "currency": "CNY"},
            "output_schema": null
        });
        let inserted: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO agents(tenant_id,name,description,draft,version,active,origin,visibility,status,draft_revision)
             VALUES(current_tenant(),$1,$2,$3,1,true,'preset','tenant','active',1)
             ON CONFLICT (tenant_id,name) DO NOTHING
             RETURNING id",
        )
        .bind(preset.name)
        .bind(preset.description)
        .bind(&spec)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(agent_id) = inserted {
            let hash = super::agent_access::spec_hash(&spec);
            sqlx::query(
                "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot,spec,content_hash,
                   status,published_at)
                 VALUES(current_tenant(),$1,1,$2,$2,$3,'published',now())
                 ON CONFLICT (tenant_id,agent_id,version) DO NOTHING",
            )
            .bind(agent_id)
            .bind(&spec)
            .bind(&hash)
            .execute(&mut **tx)
            .await?;
        }
    }
    sqlx::query("UPDATE tenants SET preset_agents_seeded=true WHERE id=current_tenant()")
        .execute(&mut **tx)
        .await?;
    Ok(())
}
