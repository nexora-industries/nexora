import { useMutation, useQuery } from "@tanstack/react-query";
import {
  ArrowRight,
  Boxes,
  CalendarDays,
  Check,
  CheckCircle2,
  ChevronRight,
  CircleAlert,
  Clock3,
  Cloud,
  Coins,
  KeyRound,
  LoaderCircle,
  Pencil,
  Plus,
  Power,
  Search,
  Tags,
  Trash2,
  X,
} from "lucide-react";
import { type KeyboardEvent, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { useSearchParams } from "react-router-dom";
import { Feedback, field, Modal, Table } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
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

const weekdayOptions = [
  { value: 1, label: "周一" },
  { value: 2, label: "周二" },
  { value: 3, label: "周三" },
  { value: 4, label: "周四" },
  { value: 5, label: "周五" },
  { value: 6, label: "周六" },
  { value: 7, label: "周日" },
];

const dayTypeOptions = [
  { value: 1, label: "普通工作日" },
  { value: 2, label: "周末" },
  { value: 3, label: "法定节假日" },
  { value: 4, label: "调休上班日" },
];

const tabOrder = ["providers", "models", "prices"] as const;
type ModelTab = (typeof tabOrder)[number];

function weekdayLabel(mask: number) {
  const days = weekdayOptions.filter((day) => mask & (1 << (day.value - 1))).map((day) => day.label);
  if (days.length === 7) return "每天";
  if (days.length === 5 && days.every((day, index) => day === weekdayOptions[index].label)) {
    return "工作日";
  }
  return days.join("、") || "不适用";
}

function dayTypeLabel(mask: number) {
  const types = dayTypeOptions
    .filter((item) => mask & (1 << (item.value - 1)))
    .map((item) => item.label);
  return types.length === 4 ? "全部日期" : types.join("、") || "不适用";
}

function maskApiKey(value: string) {
  if (!value) return "—";
  return value.length <= 8 ? "••••••••" : `••••••••${value.slice(-4)}`;
}

function kindLabel(value: string) {
  return kinds.find((kind) => kind.value === value)?.label ?? value;
}

function capabilityLabel(value: unknown) {
  return Array.isArray(value) ? value.join("、") : "—";
}

type PriceSlotDraft = {
  id: number;
  start_time: string;
  end_time: string;
  input_price: string;
  cache_hit_input_price: string;
  output_price: string;
  weekdays: number[];
  day_types: number[];
};

let nextPriceSlotId = 0;

function newPriceSlot(): PriceSlotDraft {
  nextPriceSlotId += 1;
  return {
    id: nextPriceSlotId,
    start_time: "",
    end_time: "",
    input_price: "0",
    cache_hit_input_price: "",
    output_price: "0",
    weekdays: [1, 2, 3, 4, 5, 6, 7],
    day_types: [1, 2, 3, 4],
  };
}

function EmptyFilter({ onReset }: { onReset: () => void }) {
  return (
    <output className="table-empty">
      <Search size={22} />
      <strong>没有匹配的结果</strong>
      <span>试试其他关键词或清除筛选条件。</span>
      <Button type="button" variant="outline" onClick={onReset}>
        重置筛选
      </Button>
    </output>
  );
}

export function Models(_props: Props) {
  const confirm = useConfirm();
  const [searchParams, setSearchParams] = useSearchParams();
  const requestedTab = searchParams.get("tab");
  const tab: ModelTab = tabOrder.includes(requestedTab as ModelTab)
    ? (requestedTab as ModelTab)
    : "providers";
  const providers = useQuery({
    queryKey: ["providers"],
    queryFn: async () => (await api.GET("/api/v1/providers")).data,
  });
  const models = useQuery({
    queryKey: ["models"],
    queryFn: async () => (await api.GET("/api/v1/models")).data,
  });
  const save = useSave(undefined, ["providers"], ["models"]);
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
  const [priceSlots, setPriceSlots] = useState<PriceSlotDraft[]>([]);
  const [priceModel, setPriceModel] = useState("");
  const [priceSearch, setPriceSearch] = useState("");
  const [priceFormError, setPriceFormError] = useState<Error | null>(null);
  const [notice, setNotice] = useState("");
  const [providerSearch, setProviderSearch] = useState("");
  const [providerKind, setProviderKind] = useState("all");
  const [providerStatus, setProviderStatus] = useState("all");
  const [modelSearch, setModelSearch] = useState("");
  const [modelProvider, setModelProvider] = useState("all");
  const [modelStatus, setModelStatus] = useState("all");
  const [headerActions, setHeaderActions] = useState<HTMLElement | null>(null);

  const providerRows = providers.data ?? [];
  const modelRows = models.data ?? [];
  const selectedModel = modelRows.find((model) => model.id === priceModel);
  const testingId = test.isPending ? test.variables : undefined;
  const pricedModels = modelRows.filter((model) => model.prices.length > 0).length;

  const normalizedProviderSearch = providerSearch.trim().toLowerCase();
  const filteredProviders = providerRows.filter((provider) => {
    const matchesSearch =
      !normalizedProviderSearch ||
      `${provider.name} ${kindLabel(provider.kind)} ${provider.base_url}`
        .toLowerCase()
        .includes(normalizedProviderSearch);
    const matchesKind = providerKind === "all" || provider.kind === providerKind;
    const matchesStatus =
      providerStatus === "all" || (providerStatus === "enabled" ? provider.active : !provider.active);
    return matchesSearch && matchesKind && matchesStatus;
  });

  const normalizedModelSearch = modelSearch.trim().toLowerCase();
  const filteredModels = modelRows.filter((model) => {
    const matchesSearch =
      !normalizedModelSearch ||
      `${model.name} ${model.identifier} ${model.provider_name} ${capabilityLabel(model.capabilities)}`
        .toLowerCase()
        .includes(normalizedModelSearch);
    const matchesProvider = modelProvider === "all" || model.provider_id === modelProvider;
    const matchesStatus =
      modelStatus === "all" || (modelStatus === "enabled" ? model.active : !model.active);
    return matchesSearch && matchesProvider && matchesStatus;
  });

  const normalizedPriceSearch = priceSearch.trim().toLowerCase();
  const priceModels = modelRows.filter(
    (model) =>
      !normalizedPriceSearch ||
      `${model.name} ${model.identifier} ${model.provider_name}`
        .toLowerCase()
        .includes(normalizedPriceSearch),
  );

  useEffect(() => {
    setHeaderActions(document.getElementById("page-header-actions"));
  }, []);

  useEffect(() => {
    if (tab !== "prices" || !modelRows.length) return;
    if (!modelRows.some((model) => model.id === priceModel)) setPriceModel(modelRows[0].id);
  }, [tab, modelRows, priceModel]);

  function changeTab(next: ModelTab) {
    const params = new URLSearchParams(searchParams);
    if (next === "providers") params.delete("tab");
    else params.set("tab", next);
    setSearchParams(params, { replace: true });
    setNotice("");
  }

  function handleTabKey(event: KeyboardEvent<HTMLButtonElement>, current: ModelTab) {
    const currentIndex = tabOrder.indexOf(current);
    let nextIndex = currentIndex;
    if (event.key === "ArrowRight") nextIndex = (currentIndex + 1) % tabOrder.length;
    else if (event.key === "ArrowLeft")
      nextIndex = (currentIndex - 1 + tabOrder.length) % tabOrder.length;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = tabOrder.length - 1;
    else return;
    event.preventDefault();
    const next = tabOrder[nextIndex];
    changeTab(next);
    requestAnimationFrame(() => document.getElementById(`model-tab-${next}`)?.focus());
  }

  function openPriceModal(model: Schema["ModelSummary"]) {
    setPriceSlots([]);
    setPriceFormError(null);
    save.reset();
    setPriceModal(model);
  }

  function resetProviderFilters() {
    setProviderSearch("");
    setProviderKind("all");
    setProviderStatus("all");
  }

  function resetModelFilters() {
    setModelSearch("");
    setModelProvider("all");
    setModelStatus("all");
  }

  function openProviderModels(provider: Schema["Provider"]) {
    resetModelFilters();
    setModelProvider(provider.id);
    changeTab("models");
  }

  async function deleteProvider(provider: Schema["Provider"]) {
    const description = provider.model_count
      ? `将同时删除其下 ${provider.model_count} 个模型及所有价格版本，且无法恢复。使用这些模型的智能体或会话将需要重新选择模型，历史运行与费用记录会保留。`
      : "删除后无法恢复；历史运行与费用记录会保留。";
    const confirmed = await confirm({
      title: `删除供应商「${provider.name}」？`,
      description,
      confirmText: "删除供应商",
      destructive: true,
    });
    if (!confirmed) return;
    setNotice("");
    save.reset();
    save.mutate(() => api.DELETE("/api/v1/providers/{id}", { params: { path: { id: provider.id } } }), {
      onSuccess: () => setNotice(`供应商「${provider.name}」已删除`),
    });
  }

  async function deleteModel(model: Schema["ModelSummary"]) {
    const confirmed = await confirm({
      title: `删除模型「${model.name}」？`,
      description: `${model.prices.length ? `将同时删除其 ${model.prices.length} 个价格版本。` : ""}删除后无法恢复；使用该模型的智能体或会话将需要重新选择模型，历史运行与费用记录会保留。`,
      confirmText: "删除模型",
      destructive: true,
    });
    if (!confirmed) return;
    setNotice("");
    save.reset();
    save.mutate(() => api.DELETE("/api/v1/models/{id}", { params: { path: { id: model.id } } }), {
      onSuccess: () => setNotice(`模型「${model.name}」已删除`),
    });
  }

  async function deletePriceVersion(
    model: Schema["ModelSummary"],
    price: Schema["ModelPriceRow"],
    index: number,
  ) {
    const versionLabel = `价格版本 ${String(index + 1).padStart(2, "0")}`;
    const confirmed = await confirm({
      title: `删除${versionLabel}？`,
      description: `将删除「${model.name}」生效于 ${formatTime(price.effective_from)} 的该价格版本。删除后无法恢复，历史运行与费用记录会保留。`,
      confirmText: "删除价格版本",
      destructive: true,
    });
    if (!confirmed) return;
    setNotice("");
    save.reset();
    save.mutate(
      () =>
        api.DELETE("/api/v1/models/{id}/prices/{price_id}", {
          params: { path: { id: model.id, price_id: price.id } },
        }),
      { onSuccess: () => setNotice(`${versionLabel}已删除`) },
    );
  }

  function primaryAction() {
    if (tab === "providers") {
      return (
        <Button
          className="models-primary-action"
          onClick={() => {
            save.reset();
            setProviderModal("add");
          }}
        >
          <Plus size={17} />
          新增供应商
        </Button>
      );
    }
    if (tab === "models") {
      return (
        <Button
          className="models-primary-action"
          disabled={!providerRows.length}
          title={!providerRows.length ? "请先新增供应商" : undefined}
          onClick={() => {
            save.reset();
            setModelModal("add");
          }}
        >
          <Plus size={17} />
          新增模型
        </Button>
      );
    }
    return (
      <Button
        className="models-primary-action"
        disabled={!selectedModel}
        title={!selectedModel ? "请先选择模型" : undefined}
        onClick={() => selectedModel && openPriceModal(selectedModel)}
      >
        <Plus size={17} />
        新增价格
      </Button>
    );
  }

  return (
    <div className="models-page">
      {headerActions && createPortal(primaryAction(), headerActions)}

      <div className="models-tabs" role="tablist" aria-label="模型管理分类">
        {tabOrder.map((item) => {
          const labels = { providers: "供应商", models: "模型列表", prices: "模型价格" };
          const counts = {
            providers: providerRows.length,
            models: modelRows.length,
            prices: pricedModels,
          };
          return (
            <button
              id={`model-tab-${item}`}
              key={item}
              type="button"
              role="tab"
              aria-selected={tab === item}
              aria-controls={`model-panel-${item}`}
              tabIndex={tab === item ? 0 : -1}
              className={tab === item ? "active" : ""}
              onClick={() => changeTab(item)}
              onKeyDown={(event) => handleTabKey(event, item)}
            >
              {labels[item]}
              <span>{counts[item]}</span>
            </button>
          );
        })}
      </div>

      {notice && (
        <output className="models-alert success">
          <CheckCircle2 size={17} />
          <span>{notice}</span>
          <button type="button" aria-label="关闭提示" onClick={() => setNotice("")}>
            <X size={16} />
          </button>
        </output>
      )}
      {(save.error || test.error) && !providerModal && !modelModal && !priceModal && (
        <div className="models-alert error" role="alert">
          <CircleAlert size={17} />
          <span>{(save.error ?? test.error)?.message}</span>
        </div>
      )}

      {tab === "providers" && (
        <section
          id="model-panel-providers"
          className="models-panel"
          role="tabpanel"
          aria-labelledby="model-tab-providers"
        >
          <div className="models-toolbar">
            <div className="model-search">
              <Search size={16} />
              <input
                type="search"
                aria-label="搜索供应商"
                placeholder="搜索名称、类型或服务地址"
                value={providerSearch}
                onChange={(event) => setProviderSearch(event.target.value)}
              />
            </div>
            <select
              aria-label="筛选供应商类型"
              value={providerKind}
              onChange={(event) => setProviderKind(event.target.value)}
            >
              <option value="all">全部类型</option>
              {kinds.map((kind) => (
                <option key={kind.value} value={kind.value}>
                  {kind.label}
                </option>
              ))}
            </select>
            <select
              aria-label="筛选供应商状态"
              value={providerStatus}
              onChange={(event) => setProviderStatus(event.target.value)}
            >
              <option value="all">全部状态</option>
              <option value="enabled">已启用</option>
              <option value="disabled">已停用</option>
            </select>
            <span className="models-result-count">
              显示 {filteredProviders.length} / {providerRows.length} 个供应商
            </span>
          </div>
          <Feedback error={providers.error} loading={providers.isPending} />
          <Table
            kind="providers"
            heads={["供应商", "类型", "服务地址", "API 密钥", "模型数", "状态", "更新时间", "操作"]}
            empty={!providers.isPending && filteredProviders.length === 0}
            emptyText={
              providerRows.length ? (
                <EmptyFilter onReset={resetProviderFilters} />
              ) : (
                <div className="table-empty">
                  <Cloud size={24} />
                  <strong>还没有模型供应商</strong>
                  <span>新增供应商后，即可接入并管理模型。</span>
                </div>
              )
            }
          >
            {filteredProviders.map((provider) => (
              <tr key={provider.id} className={!provider.active ? "is-disabled" : undefined}>
                <td>
                  <div className="model-primary">
                    <span className="provider-mark">
                      <Cloud size={17} />
                    </span>
                    <div>
                      <strong title={provider.name}>{provider.name}</strong>
                      <span>{provider.active ? "可供智能体调用" : "已暂停调用"}</span>
                    </div>
                  </div>
                </td>
                <td>
                  <span className="type-pill">{kindLabel(provider.kind)}</span>
                </td>
                <td>
                  <span className="provider-url" title={provider.base_url}>
                    {provider.base_url || "—"}
                  </span>
                </td>
                <td>
                  <code className="secret-value" title="API 密钥已脱敏">
                    {maskApiKey(provider.api_key)}
                  </code>
                </td>
                <td>
                  <button
                    type="button"
                    className="model-count-link"
                    onClick={() => openProviderModels(provider)}
                  >
                    {provider.model_count} 个模型
                    <ChevronRight size={13} />
                  </button>
                </td>
                <td>
                  <span className={provider.active ? "status enabled" : "status"}>
                    {provider.active ? "已启用" : "已停用"}
                  </span>
                </td>
                <td>
                  <span className="table-date">{formatTime(provider.updated_at)}</span>
                </td>
                <td>
                  <div className="row table-actions">
                    <Button
                      variant="link"
                      className="table-action"
                      onClick={() => {
                        save.reset();
                        setProviderModal(provider);
                      }}
                    >
                      <Pencil size={13} />
                      编辑
                    </Button>
                    <Button
                      variant="link"
                      className="table-action"
                      disabled={test.isPending}
                      onClick={() => {
                        setNotice("");
                        test.mutate(provider.id, {
                          onSuccess: (data) => setNotice(data?.message ?? "连接测试通过"),
                        });
                      }}
                    >
                      {testingId === provider.id ? (
                        <LoaderCircle className="spin" size={14} />
                      ) : (
                        <ArrowRight size={14} />
                      )}
                      {testingId === provider.id ? "测试中" : "连接测试"}
                    </Button>
                    <Button
                      variant="link"
                      className="table-action"
                      disabled={save.isPending}
                      onClick={() =>
                        save.mutate(
                          () =>
                            api.PATCH("/api/v1/providers/{id}", {
                              params: { path: { id: provider.id } },
                              body: { active: !provider.active },
                            }),
                          { onSuccess: () => setNotice(`供应商已${provider.active ? "停用" : "启用"}`) },
                        )
                      }
                    >
                      <Power size={13} />
                      {provider.active ? "停用" : "启用"}
                    </Button>
                    <Button
                      variant="link"
                      className="table-action negative"
                      disabled={save.isPending}
                      onClick={() => void deleteProvider(provider)}
                    >
                      <Trash2 size={13} />
                      删除
                    </Button>
                  </div>
                </td>
              </tr>
            ))}
          </Table>
        </section>
      )}

      {tab === "models" && (
        <section
          id="model-panel-models"
          className="models-panel"
          role="tabpanel"
          aria-labelledby="model-tab-models"
        >
          <div className="models-toolbar">
            <div className="model-search">
              <Search size={16} />
              <input
                type="search"
                aria-label="搜索模型"
                placeholder="搜索模型名称、标识或能力"
                value={modelSearch}
                onChange={(event) => setModelSearch(event.target.value)}
              />
            </div>
            <select
              aria-label="筛选模型供应商"
              value={modelProvider}
              onChange={(event) => setModelProvider(event.target.value)}
            >
              <option value="all">全部供应商</option>
              {providerRows.map((provider) => (
                <option key={provider.id} value={provider.id}>
                  {provider.name}
                </option>
              ))}
            </select>
            <select
              aria-label="筛选模型状态"
              value={modelStatus}
              onChange={(event) => setModelStatus(event.target.value)}
            >
              <option value="all">全部状态</option>
              <option value="enabled">已启用</option>
              <option value="disabled">已停用</option>
            </select>
            <span className="models-result-count">
              显示 {filteredModels.length} / {modelRows.length} 个模型
            </span>
          </div>
          <Feedback error={models.error} loading={models.isPending} />
          <Table
            kind="models"
            heads={["模型", "供应商", "能力", "最新价格", "状态", "操作"]}
            empty={!models.isPending && filteredModels.length === 0}
            emptyText={
              modelRows.length ? (
                <EmptyFilter onReset={resetModelFilters} />
              ) : (
                <div className="table-empty">
                  <Boxes size={24} />
                  <strong>还没有模型</strong>
                  <span>
                    {providerRows.length
                      ? "新增模型并配置能力后，即可供智能体使用。"
                      : "请先新增供应商，再接入模型。"}
                  </span>
                </div>
              )
            }
          >
            {filteredModels.map((model) => {
              const price = model.prices[0];
              return (
                <tr key={model.id} className={!model.active ? "is-disabled" : undefined}>
                  <td>
                    <div className="model-primary">
                      <span className="provider-mark model-mark">
                        <Boxes size={17} />
                      </span>
                      <div>
                        <strong title={model.name}>{model.name}</strong>
                        <code>{model.identifier}</code>
                      </div>
                    </div>
                  </td>
                  <td>
                    <span className="provider-name">{model.provider_name}</span>
                  </td>
                  <td>
                    <span className="capability-value" title={capabilityLabel(model.capabilities)}>
                      {capabilityLabel(model.capabilities)}
                    </span>
                  </td>
                  <td>
                    {price ? (
                      <div className="price-summary">
                        <span>
                          输入 <strong>{price.input_price}</strong> · 输出{" "}
                          <strong>{price.output_price}</strong>
                        </span>
                        <small>
                          {price.currency} / {price.unit}
                        </small>
                      </div>
                    ) : (
                      <button
                        type="button"
                        className="missing-price"
                        onClick={() => openPriceModal(model)}
                      >
                        <CircleAlert size={13} />
                        待配置价格
                      </button>
                    )}
                  </td>
                  <td>
                    <span className={model.active ? "status enabled" : "status"}>
                      {model.active ? "已启用" : "已停用"}
                    </span>
                  </td>
                  <td>
                    <div className="row table-actions">
                      <Button
                        variant="link"
                        className="table-action"
                        onClick={() => {
                          save.reset();
                          setModelModal(model);
                        }}
                      >
                        <Pencil size={13} />
                        编辑
                      </Button>
                      <Button
                        variant="link"
                        className="table-action"
                        onClick={() => openPriceModal(model)}
                      >
                        <Tags size={13} />
                        设置价格
                      </Button>
                      <Button
                        variant="link"
                        className="table-action"
                        disabled={save.isPending}
                        onClick={() =>
                          save.mutate(
                            () =>
                              api.PATCH("/api/v1/models/{id}", {
                                params: { path: { id: model.id } },
                                body: { active: !model.active },
                              }),
                            { onSuccess: () => setNotice(`模型已${model.active ? "停用" : "启用"}`) },
                          )
                        }
                      >
                        <Power size={13} />
                        {model.active ? "停用" : "启用"}
                      </Button>
                      <Button
                        variant="link"
                        className="table-action negative"
                        disabled={save.isPending}
                        onClick={() => void deleteModel(model)}
                      >
                        <Trash2 size={13} />
                        删除
                      </Button>
                    </div>
                  </td>
                </tr>
              );
            })}
          </Table>
          <p className="models-footnote">
            能力标识支持 chat、tools、vision、json 等，多个标识使用逗号分隔。
          </p>
        </section>
      )}

      {tab === "prices" && (
        <section
          id="model-panel-prices"
          className="models-panel"
          role="tabpanel"
          aria-labelledby="model-tab-prices"
        >
          <Feedback error={models.error} loading={models.isPending} />
          <div className="pricing-workspace">
            <aside className="price-models" aria-label="选择计价模型">
              <div className="price-models-head">
                <div>
                  <h2>选择模型</h2>
                  <span>{modelRows.length} 个可配置模型</span>
                </div>
                <Tags size={18} />
              </div>
              <div className="price-model-search model-search">
                <Search size={15} />
                <input
                  type="search"
                  aria-label="搜索计价模型"
                  placeholder="搜索模型或供应商"
                  value={priceSearch}
                  onChange={(event) => setPriceSearch(event.target.value)}
                />
              </div>
              <div className="price-model-options">
                {priceModels.map((model) => (
                  <button
                    key={model.id}
                    type="button"
                    className={
                      model.id === selectedModel?.id ? "price-model-option active" : "price-model-option"
                    }
                    aria-pressed={model.id === selectedModel?.id}
                    onClick={() => setPriceModel(model.id)}
                  >
                    <span className="price-model-title">
                      <strong title={model.name}>{model.name}</strong>
                      <i className={model.active ? "active-dot" : "active-dot disabled"} />
                    </span>
                    <small>{model.provider_name}</small>
                    <span className="price-model-meta">
                      {model.prices.length ? `${model.prices.length} 个价格版本` : "尚未定价"}
                    </span>
                  </button>
                ))}
                {!priceModels.length && (
                  <div className="price-options-empty">
                    <span>没有匹配的模型</span>
                    <Button type="button" variant="link" onClick={() => setPriceSearch("")}>
                      清除搜索
                    </Button>
                  </div>
                )}
              </div>
            </aside>

            <div className="pricing-detail">
              {selectedModel ? (
                <>
                  <div className="pricing-detail-head">
                    <div>
                      <div className="pricing-model-name">
                        <h2>{selectedModel.name}</h2>
                        <span className={selectedModel.active ? "status enabled" : "status"}>
                          {selectedModel.active ? "已启用" : "已停用"}
                        </span>
                      </div>
                      <p>
                        {selectedModel.provider_name}
                        <span>·</span>
                        <code>{selectedModel.identifier}</code>
                      </p>
                    </div>
                    <Button variant="outline" onClick={() => openPriceModal(selectedModel)}>
                      <Plus size={15} />
                      新增价格版本
                    </Button>
                  </div>
                  <div className="pricing-detail-body">
                    <div className="price-list-head">
                      <div>
                        <h3>价格版本</h3>
                        <p>单位：百万 tokens，时段按北京时间计算</p>
                      </div>
                      <span>{selectedModel.prices.length} 个版本</span>
                    </div>
                    {selectedModel.prices.map((price, index) => {
                      const versionLabel = `价格版本 ${String(index + 1).padStart(2, "0")}`;
                      return (
                        <article className="price-version" key={price.id}>
                          <div className="price-version-head">
                            <div>
                              <strong>{versionLabel}</strong>
                              {index === 0 && <span className="latest-price">最新版本</span>}
                            </div>
                            <div className="price-version-actions">
                              <span>生效于 {formatTime(price.effective_from)}</span>
                              <Button
                                variant="link"
                                className="price-version-delete negative"
                                disabled={save.isPending}
                                aria-label={`删除${versionLabel}`}
                                onClick={() => void deletePriceVersion(selectedModel, price, index)}
                              >
                                <Trash2 size={13} />
                                删除
                              </Button>
                            </div>
                          </div>
                          <div className="price-metrics">
                            <div>
                              <span>输入 · 缓存未命中</span>
                              <strong>{price.input_price}</strong>
                              <small>
                                {price.currency} / {price.unit}
                              </small>
                            </div>
                            <div>
                              <span>输入 · 缓存命中</span>
                              <strong>{price.cache_hit_input_price}</strong>
                              <small>
                                {price.currency} / {price.unit}
                              </small>
                            </div>
                            <div>
                              <span>输出</span>
                              <strong>{price.output_price}</strong>
                              <small>
                                {price.currency} / {price.unit}
                              </small>
                            </div>
                          </div>
                          <div className="price-rules">
                            <span>
                              <Clock3 size={14} />
                              {price.start_time && price.end_time
                                ? `${price.start_time}–${price.end_time}`
                                : "全天适用"}
                            </span>
                            <span>
                              <CalendarDays size={14} />
                              {weekdayLabel(price.weekdays)}
                            </span>
                            <span>
                              <Check size={14} />
                              {dayTypeLabel(price.day_types)}
                            </span>
                          </div>
                        </article>
                      );
                    })}
                    {!selectedModel.prices.length && (
                      <div className="pricing-empty">
                        <Coins size={30} />
                        <h3>尚未配置价格</h3>
                        <p>添加全天基础价格，或按星期、日期类型与不同时段设置价格。</p>
                        <Button onClick={() => openPriceModal(selectedModel)}>
                          <Plus size={16} />
                          新增价格
                        </Button>
                      </div>
                    )}
                  </div>
                </>
              ) : (
                <div className="pricing-empty">
                  <Tags size={30} />
                  <h3>选择一个模型</h3>
                  <p>从左侧选择模型，查看历史价格并新增计价规则。</p>
                </div>
              )}
            </div>
          </div>
        </section>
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
              api_key: field(data, "api_key"),
            };
            save.mutate(
              () =>
                providerModal === "add"
                  ? api.POST("/api/v1/providers", { body: form })
                  : api.PATCH("/api/v1/providers/{id}", {
                      params: { path: { id: providerModal.id } },
                      body: { ...form, active: field(data, "active") === "on" },
                    }),
              {
                onSuccess: () => {
                  setProviderModal(null);
                  setNotice(`供应商已${providerModal === "add" ? "新增" : "保存"}`);
                },
              },
            );
          }}
        >
          <p className="form-intro">配置模型服务的连接信息。保存后可先进行连接测试，再接入模型。</p>
          <div className="form-grid two">
            <label>
              供应商名称
              <input
                required
                name="name"
                defaultValue={providerModal === "add" ? "" : providerModal.name}
                maxLength={80}
                placeholder="例如：DeepSeek"
              />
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
            <label className="span-2">
              服务地址
              <input
                name="base_url"
                defaultValue={providerModal === "add" ? "" : providerModal.base_url}
                placeholder="https://api.example.com/v1"
              />
              <span className="form-hint">填写兼容接口的基础地址，无需添加具体模型路径。</span>
            </label>
            <label className="span-2">
              API 密钥
              <div className="field-with-icon">
                <KeyRound size={16} />
                <input
                  type="password"
                  name="api_key"
                  autoComplete="off"
                  placeholder="输入供应商 API 密钥"
                  defaultValue={providerModal === "add" ? "" : providerModal.api_key}
                />
              </div>
              <span className="form-hint">密钥仅用于服务端调用，列表中始终以脱敏形式展示。</span>
            </label>
          </div>
          {providerModal !== "add" && (
            <label className="inline-check form-active-check">
              <input type="checkbox" name="active" defaultChecked={providerModal.active} />
              启用此供应商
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
                {
                  onSuccess: () => {
                    setModelModal(null);
                    setNotice("模型已新增");
                  },
                },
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
                {
                  onSuccess: () => {
                    setModelModal(null);
                    setNotice("模型已保存");
                  },
                },
              );
            }
          }}
        >
          <p className="form-intro">
            模型标识需与供应商接口返回的标识一致，能力标识用于匹配智能体的调用要求。
          </p>
          <div className="form-grid two">
            {modelModal === "add" ? (
              <label className="span-2">
                供应商
                <select required name="provider_id" defaultValue="">
                  <option value="" disabled>
                    请选择供应商
                  </option>
                  {providerRows.map((provider) => (
                    <option key={provider.id} value={provider.id}>
                      {provider.name}
                    </option>
                  ))}
                </select>
              </label>
            ) : (
              <p className="form-provider span-2">
                <Cloud size={15} />
                供应商：{modelModal.provider_name}
              </p>
            )}
            <label>
              模型名称
              <input
                required
                name="name"
                defaultValue={modelModal === "add" ? "" : modelModal.name}
                maxLength={80}
                placeholder="例如：DeepSeek Chat"
              />
            </label>
            <label>
              模型标识
              <input
                required
                name="identifier"
                className="mono"
                defaultValue={modelModal === "add" ? "" : modelModal.identifier}
                maxLength={80}
                placeholder="deepseek-chat"
              />
            </label>
            <label className="span-2">
              能力（用逗号分隔）
              <input
                name="capabilities"
                placeholder="chat,tools"
                defaultValue={
                  modelModal === "add"
                    ? "chat"
                    : capabilityLabel(modelModal.capabilities).replaceAll("、", ",")
                }
              />
              <span className="form-hint">
                常用标识：chat（对话）、tools（工具调用）、vision（视觉）、json（结构化输出）。
              </span>
            </label>
          </div>
          {modelModal !== "add" && (
            <label className="inline-check form-active-check">
              <input type="checkbox" name="active" defaultChecked={modelModal.active} />
              启用此模型
            </label>
          )}
        </Modal>
      )}

      {priceModal && (
        <Modal
          title={`设置价格 · ${priceModal.name}`}
          close={() => setPriceModal(null)}
          busy={save.isPending}
          error={priceFormError ?? save.error}
          onSave={(data) => {
            if (priceSlots.some((slot) => !slot.weekdays.length || !slot.day_types.length)) {
              setPriceFormError(new Error("每个时段至少选择一个星期和一种日期类型"));
              return;
            }
            setPriceFormError(null);
            const effective = field(data, "effective_from");
            save.mutate(
              () =>
                api.POST("/api/v1/models/{id}/prices/batch", {
                  params: { path: { id: priceModal.id } },
                  body: {
                    base: {
                      input_price: Number(field(data, "input_price")),
                      cache_hit_input_price: field(data, "cache_hit_input_price")
                        ? Number(field(data, "cache_hit_input_price"))
                        : null,
                      output_price: Number(field(data, "output_price")),
                    },
                    time_slots: priceSlots.map((slot) => ({
                      start_time: slot.start_time,
                      end_time: slot.end_time,
                      input_price: Number(slot.input_price),
                      cache_hit_input_price: slot.cache_hit_input_price
                        ? Number(slot.cache_hit_input_price)
                        : null,
                      output_price: Number(slot.output_price),
                      weekdays: slot.weekdays,
                      day_types: slot.day_types,
                    })),
                    currency: field(data, "currency"),
                    effective_from: effective ? new Date(effective).toISOString() : null,
                  },
                }),
              {
                onSuccess: () => {
                  setPriceModel(priceModal.id);
                  setPriceModal(null);
                  setNotice("价格版本已保存");
                },
              },
            );
          }}
        >
          <div className="price-form">
            <p className="form-intro">
              先设置全天基础价格，再按需添加分时价格。分时规则优先于基础价格，支持跨零点时段。
            </p>
            <section className="price-form-section" aria-labelledby="base-price-title">
              <div className="form-section-title">
                <div>
                  <h3 id="base-price-title">基础价格</h3>
                  <p>适用于所有星期和日期类型</p>
                </div>
                <Coins size={18} />
              </div>
              <div className="form-grid two">
                <label>
                  输入单价（缓存未命中）
                  <input
                    required
                    type="number"
                    step="0.000001"
                    min="0"
                    name="input_price"
                    defaultValue="0"
                  />
                </label>
                <label>
                  输入单价（缓存命中）
                  <input
                    type="number"
                    step="0.000001"
                    min="0"
                    name="cache_hit_input_price"
                    placeholder="留空则同缓存未命中"
                  />
                </label>
                <label>
                  输出单价
                  <input
                    required
                    type="number"
                    step="0.000001"
                    min="0"
                    name="output_price"
                    defaultValue="0"
                  />
                </label>
                <label>
                  币种
                  <input name="currency" defaultValue="CNY" maxLength={8} />
                </label>
                <label className="span-2">
                  生效时间
                  <input type="datetime-local" name="effective_from" />
                  <span className="form-hint">留空则立即生效；计价单位固定为百万 tokens。</span>
                </label>
              </div>
            </section>
            <section className="price-form-section" aria-labelledby="slot-price-title">
              <div className="form-section-title">
                <div>
                  <h3 id="slot-price-title">分时价格</h3>
                  <p>可添加多个不重叠时段，时段价格优先</p>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => setPriceSlots([...priceSlots, newPriceSlot()])}
                >
                  <Plus size={15} />
                  添加时段
                </Button>
              </div>
              {!priceSlots.length && <p className="slots-empty">无需分时计价时，可直接保存基础价格。</p>}
              {priceSlots.map((slot, index) => (
                <div key={slot.id} className="price-slot">
                  <div className="price-slot-head">
                    <strong>时段 {index + 1}</strong>
                    <Button
                      type="button"
                      variant="link"
                      onClick={() => setPriceSlots(priceSlots.filter((item) => item.id !== slot.id))}
                    >
                      <X size={14} />
                      移除
                    </Button>
                  </div>
                  <div className="form-grid two">
                    <label>
                      时段开始时间
                      <input
                        required
                        type="time"
                        step="60"
                        value={slot.start_time}
                        onChange={(event) =>
                          setPriceSlots(
                            priceSlots.map((item, itemIndex) =>
                              itemIndex === index ? { ...item, start_time: event.target.value } : item,
                            ),
                          )
                        }
                      />
                    </label>
                    <label>
                      时段结束时间
                      <input
                        required
                        type="time"
                        step="60"
                        value={slot.end_time}
                        onChange={(event) =>
                          setPriceSlots(
                            priceSlots.map((item, itemIndex) =>
                              itemIndex === index ? { ...item, end_time: event.target.value } : item,
                            ),
                          )
                        }
                      />
                    </label>
                    <label>
                      时段输入单价
                      <input
                        required
                        type="number"
                        step="0.000001"
                        min="0"
                        value={slot.input_price}
                        onChange={(event) =>
                          setPriceSlots(
                            priceSlots.map((item, itemIndex) =>
                              itemIndex === index ? { ...item, input_price: event.target.value } : item,
                            ),
                          )
                        }
                      />
                    </label>
                    <label>
                      时段输入单价（缓存命中）
                      <input
                        type="number"
                        step="0.000001"
                        min="0"
                        value={slot.cache_hit_input_price}
                        placeholder="留空则同缓存未命中"
                        onChange={(event) =>
                          setPriceSlots(
                            priceSlots.map((item, itemIndex) =>
                              itemIndex === index
                                ? { ...item, cache_hit_input_price: event.target.value }
                                : item,
                            ),
                          )
                        }
                      />
                    </label>
                    <label>
                      时段输出单价
                      <input
                        required
                        type="number"
                        step="0.000001"
                        min="0"
                        value={slot.output_price}
                        onChange={(event) =>
                          setPriceSlots(
                            priceSlots.map((item, itemIndex) =>
                              itemIndex === index ? { ...item, output_price: event.target.value } : item,
                            ),
                          )
                        }
                      />
                    </label>
                  </div>
                  <fieldset className="slot-options">
                    <legend>适用星期</legend>
                    <div>
                      {weekdayOptions.map((day) => (
                        <label key={day.value} className="inline-check">
                          <input
                            type="checkbox"
                            checked={slot.weekdays.includes(day.value)}
                            onChange={(event) =>
                              setPriceSlots(
                                priceSlots.map((item, itemIndex) =>
                                  itemIndex === index
                                    ? {
                                        ...item,
                                        weekdays: event.target.checked
                                          ? [...item.weekdays, day.value].sort((a, b) => a - b)
                                          : item.weekdays.filter((value) => value !== day.value),
                                      }
                                    : item,
                                ),
                              )
                            }
                          />
                          {day.label}
                        </label>
                      ))}
                    </div>
                  </fieldset>
                  <fieldset className="slot-options">
                    <legend>日期类型</legend>
                    <div>
                      {dayTypeOptions.map((dayType) => (
                        <label key={dayType.value} className="inline-check">
                          <input
                            type="checkbox"
                            checked={slot.day_types.includes(dayType.value)}
                            onChange={(event) =>
                              setPriceSlots(
                                priceSlots.map((item, itemIndex) =>
                                  itemIndex === index
                                    ? {
                                        ...item,
                                        day_types: event.target.checked
                                          ? [...item.day_types, dayType.value].sort((a, b) => a - b)
                                          : item.day_types.filter((value) => value !== dayType.value),
                                      }
                                    : item,
                                ),
                              )
                            }
                          />
                          {dayType.label}
                        </label>
                      ))}
                    </div>
                  </fieldset>
                </div>
              ))}
            </section>
          </div>
        </Modal>
      )}
    </div>
  );
}
