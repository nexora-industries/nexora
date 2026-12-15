import { useMutation, useQuery } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { useState } from "react";
import { Feedback, field, Modal, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";
import type { Props } from "./members";

const kinds = [
  { value: "mock", label: "模拟" },
  { value: "openai", label: "OpenAI" },
  { value: "azure", label: "Azure" },
  { value: "custom", label: "自定义" },
];

export function Models(_props: Props) {
  const [tab, setTab] = useState<"providers" | "models" | "prices">("providers");
  const providers = useQuery({
    queryKey: ["providers"],
    queryFn: async () => (await api.GET("/api/v1/providers")).data,
  });
  const models = useQuery({
    queryKey: ["models"],
    queryFn: async () => (await api.GET("/api/v1/models")).data,
  });
  const save = useSave();
  const test = useMutation({
    mutationFn: async (id: string) =>
      (
        await api.POST("/api/v1/providers/{id}/test", {
          params: { path: { id } },
        })
      ).data,
  });
  const [providerModal, setProviderModal] = useState<Schema["Provider"] | "add" | null>(null);
  const [modelModal, setModelModal] = useState<Schema["ModelSummary"] | "add" | null>(null);
  const [priceModal, setPriceModal] = useState<Schema["ModelSummary"] | null>(null);
  const [priceModel, setPriceModel] = useState("");
  const [notice, setNotice] = useState("");
  const selectedModel = models.data?.find((m) => m.id === priceModel);
  return (
    <>
      <div className="page-head">
        <div>
          <h1>模型管理</h1>
          <p className="muted">维护模型供应商、模型目录与计价规则。</p>
        </div>
      </div>
      <div className="tabs">
        <button type="button" className={tab === "providers" ? "active" : ""} onClick={() => setTab("providers")}>
          供应商
        </button>
        <button type="button" className={tab === "models" ? "active" : ""} onClick={() => setTab("models")}>
          模型列表
        </button>
        <button type="button" className={tab === "prices" ? "active" : ""} onClick={() => setTab("prices")}>
          模型价格
        </button>
      </div>
      {notice && <p className="notice ok">{notice}</p>}
      {tab === "providers" && (
        <>
          <div className="record-tools">
            <span className="muted text-sm">共 {providers.data?.length ?? 0} 个供应商</span>
            <Button
              className="ml-auto"
              onClick={() => {
                save.reset();
                setProviderModal("add");
              }}
            >
              <Plus size={16} />
              新增供应商
            </Button>
          </div>
          <Feedback error={providers.error} loading={providers.isPending} />
          <Table
            kind="providers"
            heads={["供应商", "类型", "服务地址", "凭据引用", "模型数", "状态", "更新时间", "操作"]}
            empty={providers.data?.length === 0}
          >
            {providers.data?.map((provider) => (
              <tr key={provider.id}>
                <td>
                  <strong>{provider.name}</strong>
                </td>
                <td>{kinds.find((k) => k.value === provider.kind)?.label ?? provider.kind}</td>
                <td className="truncate max-w-64">{provider.base_url || "—"}</td>
                <td className="truncate max-w-48">{provider.credential_ref || "—"}</td>
                <td>{provider.model_count}</td>
                <td>
                  <span className={provider.active ? "status enabled" : "status"}>
                    {provider.active ? "已启用" : "已停用"}
                  </span>
                </td>
                <td>{formatTime(provider.updated_at)}</td>
                <td>
                  <div className="row gap-2">
                    <Button
                      variant="link"
                      onClick={() => {
                        save.reset();
                        setProviderModal(provider);
                      }}
                    >
                      编辑
                    </Button>
                    <Button
                      variant="link"
                      onClick={() =>
                        test.mutate(provider.id, {
                          onSuccess: (data) => setNotice(data?.message ?? ""),
                        })
                      }
                    >
                      连接测试
                    </Button>
                    <Button
                      variant="link"
                      onClick={() =>
                        save.mutate(() =>
                          api.PATCH("/api/v1/providers/{id}", {
                            params: { path: { id: provider.id } },
                            body: { active: !provider.active },
                          }),
                        )
                      }
                    >
                      {provider.active ? "停用" : "启用"}
                    </Button>
                  </div>
                </td>
              </tr>
            ))}
          </Table>
          <Feedback error={save.error ?? test.error} />
        </>
      )}
      {tab === "models" && (
        <>
          <div className="record-tools">
            <span className="muted text-sm">共 {models.data?.length ?? 0} 个模型</span>
            <Button
              className="ml-auto"
              disabled={!providers.data?.length}
              onClick={() => {
                save.reset();
                setModelModal("add");
              }}
            >
              <Plus size={16} />
              新增模型
            </Button>
          </div>
          <Feedback error={models.error} loading={models.isPending} />
          <Table
            kind="models"
            heads={["模型", "供应商", "标识", "能力", "最新价格", "状态", "操作"]}
            empty={models.data?.length === 0}
          >
            {models.data?.map((model) => {
              const price = model.prices[0];
              return (
                <tr key={model.id}>
                  <td>
                    <strong>{model.name}</strong>
                  </td>
                  <td>{model.provider_name}</td>
                  <td className="mono">{model.identifier}</td>
                  <td>{Array.isArray(model.capabilities) ? model.capabilities.join("、") : "—"}</td>
                  <td>
                    {price
                      ? `入 ${price.input_price} / 出 ${price.output_price} ${price.currency}（${price.unit}）`
                      : "—"}
                  </td>
                  <td>
                    <span className={model.active ? "status enabled" : "status"}>
                      {model.active ? "已启用" : "已停用"}
                    </span>
                  </td>
                  <td>
                    <div className="row gap-2">
                      <Button
                        variant="link"
                        onClick={() => {
                          save.reset();
                          setModelModal(model);
                        }}
                      >
                        编辑
                      </Button>
                      <Button variant="link" onClick={() => setPriceModal(model)}>
                        设置价格
                      </Button>
                      <Button
                        variant="link"
                        onClick={() =>
                          save.mutate(() =>
                            api.PATCH("/api/v1/models/{id}", {
                              params: { path: { id: model.id } },
                              body: { active: !model.active },
                            }),
                          )
                        }
                      >
                        {model.active ? "停用" : "启用"}
                      </Button>
                    </div>
                  </td>
                </tr>
              );
            })}
          </Table>
          <p className="muted text-sm mt-3">能力配置可填写 chat、tools、vision、json 等标识。</p>
        </>
      )}
      {tab === "prices" && (
        <>
          <div className="toolbar">
            <label className="inline-default">
              选择模型
              <select value={priceModel} onChange={(event) => setPriceModel(event.target.value)}>
                <option value="">请选择模型</option>
                {models.data?.map((model) => (
                  <option key={model.id} value={model.id}>
                    {model.name}（{model.provider_name}）
                  </option>
                ))}
              </select>
            </label>
            {selectedModel && <Button onClick={() => setPriceModal(selectedModel)}>新增价格</Button>}
          </div>
          {selectedModel && (
            <Table
              kind="prices"
              heads={["计价单位", "输入单价", "输出单价", "币种", "生效时间"]}
              empty={selectedModel.prices.length === 0}
            >
              {selectedModel.prices.map((price) => (
                <tr key={price.id}>
                  <td>{price.unit}</td>
                  <td>{price.input_price}</td>
                  <td>{price.output_price}</td>
                  <td>{price.currency}</td>
                  <td>{formatTime(price.effective_from)}</td>
                </tr>
              ))}
            </Table>
          )}
          {!selectedModel && <p className="muted">请选择模型查看或设置价格。</p>}
        </>
      )}
      {providerModal && (
        <Modal
          title={providerModal === "add" ? "新增供应商" : "编辑供应商"}
          close={() => setProviderModal(null)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) => {
            const form = {
              name: field(data, "name"),
              kind: field(data, "kind"),
              base_url: field(data, "base_url"),
              credential_ref: field(data, "credential_ref"),
            };
            save.mutate(
              () =>
                providerModal === "add"
                  ? api.POST("/api/v1/providers", { body: form })
                  : api.PATCH("/api/v1/providers/{id}", {
                      params: { path: { id: providerModal.id } },
                      body: { ...form, active: field(data, "active") === "on" },
                    }),
              { onSuccess: () => setProviderModal(null) },
            );
          }}
        >
          <label>
            供应商名称
            <input required name="name" defaultValue={providerModal === "add" ? "" : providerModal.name} maxLength={80} />
          </label>
          <label>
            类型
            <select name="kind" defaultValue={providerModal === "add" ? "mock" : providerModal.kind}>
              {kinds.map((kind) => (
                <option key={kind.value} value={kind.value}>
                  {kind.label}
                </option>
              ))}
            </select>
          </label>
          <label>
            服务地址
            <input name="base_url" defaultValue={providerModal === "add" ? "" : providerModal.base_url} />
          </label>
          <label>
            凭据引用
            <input
              name="credential_ref"
              placeholder="凭据库中的引用标识，不直接保存密钥"
              defaultValue={providerModal === "add" ? "" : providerModal.credential_ref}
            />
          </label>
          {providerModal !== "add" && (
            <label className="inline-check">
              <input type="checkbox" name="active" defaultChecked={providerModal.active} />
              启用
            </label>
          )}
        </Modal>
      )}
      {modelModal && (
        <Modal
          title={modelModal === "add" ? "新增模型" : "编辑模型"}
          close={() => setModelModal(null)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) => {
            const capabilities = field(data, "capabilities")
              .split(/[,，]/)
              .map((item) => item.trim())
              .filter(Boolean);
            if (modelModal === "add") {
              save.mutate(
                () =>
                  api.POST("/api/v1/models", {
                    body: {
                      provider_id: field(data, "provider_id"),
                      name: field(data, "name"),
                      identifier: field(data, "identifier"),
                      capabilities,
                    },
                  }),
                { onSuccess: () => setModelModal(null) },
              );
            } else {
              save.mutate(
                () =>
                  api.PATCH("/api/v1/models/{id}", {
                    params: { path: { id: modelModal.id } },
                    body: {
                      name: field(data, "name"),
                      identifier: field(data, "identifier"),
                      capabilities,
                      active: field(data, "active") === "on",
                    },
                  }),
                { onSuccess: () => setModelModal(null) },
              );
            }
          }}
        >
          {modelModal === "add" ? (
            <label>
              供应商
              <select required name="provider_id" defaultValue="">
                <option value="" disabled>
                  请选择供应商
                </option>
                {providers.data?.map((provider) => (
                  <option key={provider.id} value={provider.id}>
                    {provider.name}
                  </option>
                ))}
              </select>
            </label>
          ) : (
            <p className="muted text-sm">供应商：{modelModal.provider_name}</p>
          )}
          <label>
            模型名称
            <input required name="name" defaultValue={modelModal === "add" ? "" : modelModal.name} maxLength={80} />
          </label>
          <label>
            模型标识
            <input
              required
              name="identifier"
              className="mono"
              defaultValue={modelModal === "add" ? "" : modelModal.identifier}
              maxLength={80}
            />
          </label>
          <label>
            能力（用逗号分隔）
            <input
              name="capabilities"
              placeholder="chat,tools"
              defaultValue={
                modelModal === "add"
                  ? "chat"
                  : Array.isArray(modelModal.capabilities)
                    ? modelModal.capabilities.join(",")
                    : ""
              }
            />
          </label>
          {modelModal !== "add" && (
            <label className="inline-check">
              <input type="checkbox" name="active" defaultChecked={modelModal.active} />
              启用
            </label>
          )}
        </Modal>
      )}
      {priceModal && (
        <Modal
          title={`设置价格 · ${priceModal.name}`}
          close={() => setPriceModal(null)}
          busy={save.isPending}
          error={save.error}
          onSave={(data) => {
            const effective = field(data, "effective_from");
            save.mutate(
              () =>
                api.POST("/api/v1/models/{id}/prices", {
                  params: { path: { id: priceModal.id } },
                  body: {
                    unit: field(data, "unit"),
                    input_price: Number(field(data, "input_price")),
                    output_price: Number(field(data, "output_price")),
                    currency: field(data, "currency"),
                    effective_from: effective ? new Date(effective).toISOString() : null,
                  },
                }),
              { onSuccess: () => setPriceModal(null) },
            );
          }}
        >
          <label>
            计价单位
            <input name="unit" defaultValue="千 tokens" maxLength={40} />
          </label>
          <div className="form-grid two">
            <label>
              输入单价
              <input required type="number" step="0.000001" min="0" name="input_price" defaultValue="0" />
            </label>
            <label>
              输出单价
              <input required type="number" step="0.000001" min="0" name="output_price" defaultValue="0" />
            </label>
            <label>
              币种
              <input name="currency" defaultValue="CNY" maxLength={8} />
            </label>
            <label>
              生效时间
              <input type="datetime-local" name="effective_from" />
            </label>
          </div>
        </Modal>
      )}
    </>
  );
}
