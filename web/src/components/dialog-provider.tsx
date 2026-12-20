import {
  type FormEvent,
  type ReactNode,
  createContext,
  useCallback,
  useContext,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "./ui/alert-dialog";
import { Button } from "./ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "./ui/dialog";

export type ConfirmOptions = {
  title: ReactNode;
  description?: ReactNode;
  confirmText?: string;
  cancelText?: string;
  /** 危险操作使用更醒目的确认按钮。 */
  destructive?: boolean;
};

export type PromptOptions = {
  title: ReactNode;
  description?: ReactNode;
  label?: ReactNode;
  defaultValue?: string;
  placeholder?: string;
  confirmText?: string;
  cancelText?: string;
  /** 不允许提交空白内容。 */
  required?: boolean;
  multiline?: boolean;
  validate?: (value: string) => string | null;
};

type ConfirmEntry = {
  kind: "confirm";
  id: number;
  options: ConfirmOptions;
  resolve: (value: boolean) => void;
  settled: boolean;
};

type PromptEntry = {
  kind: "prompt";
  id: number;
  options: PromptOptions;
  resolve: (value: string | null) => void;
  settled: boolean;
};

type Entry = ConfirmEntry | PromptEntry;

type DialogContextValue = {
  confirm: (options: ConfirmOptions) => Promise<boolean>;
  prompt: (options: PromptOptions) => Promise<string | null>;
};

const DialogContext = createContext<DialogContextValue | null>(null);

function useDialogContext() {
  const context = useContext(DialogContext);
  if (!context) throw new Error("确认与输入对话框必须在 DialogProvider 内使用");
  return context;
}

/** 打开基于 shadcn AlertDialog 的确认框，取消或按 Esc 时返回 false。 */
export function useConfirm() {
  return useDialogContext().confirm;
}

/** 打开基于 shadcn Dialog 的输入框，取消时返回 null。 */
export function usePrompt() {
  return useDialogContext().prompt;
}

/**
 * 全局确认/输入对话框宿主。对话框通过 Portal 渲染；如果页面上有原生 <dialog>（例如
 * 记录编辑弹窗），则挂到最上层的那个里面，避免被浏览器置顶的原生弹窗遮挡。
 */
export function DialogProvider({ children }: { children: ReactNode }) {
  const [queue, setQueue] = useState<Entry[]>([]);
  const nextId = useRef(0);

  const confirm = useCallback((options: ConfirmOptions) => {
    return new Promise<boolean>((resolve) => {
      nextId.current += 1;
      setQueue((current) => [
        ...current,
        {
          kind: "confirm",
          id: nextId.current,
          options,
          resolve,
          settled: false,
        },
      ]);
    });
  }, []);

  const prompt = useCallback((options: PromptOptions) => {
    return new Promise<string | null>((resolve) => {
      nextId.current += 1;
      setQueue((current) => [
        ...current,
        {
          kind: "prompt",
          id: nextId.current,
          options,
          resolve,
          settled: false,
        },
      ]);
    });
  }, []);

  const value = useMemo(() => ({ confirm, prompt }), [confirm, prompt]);
  const active = queue[0] ?? null;
  let portalContainer: HTMLElement | undefined;
  if (typeof document !== "undefined") {
    const nativeDialogs = document.querySelectorAll("dialog[open]");
    portalContainer =
      nativeDialogs.length > 0
        ? (nativeDialogs[nativeDialogs.length - 1] as HTMLElement)
        : document.body;
  }

  function finish(entry: Entry, accepted: boolean, value?: string) {
    if (entry.settled) return;
    entry.settled = true;
    if (entry.kind === "confirm") entry.resolve(accepted);
    else entry.resolve(accepted ? (value ?? "") : null);
    setQueue((current) => current.filter((item) => item.id !== entry.id));
  }

  return (
    <DialogContext.Provider value={value}>
      {children}
      {active?.kind === "confirm" && (
        <ConfirmDialog
          key={active.id}
          entry={active}
          portalContainer={portalContainer}
          onCancel={() => finish(active, false)}
          onConfirm={() => finish(active, true)}
        />
      )}
      {active?.kind === "prompt" && (
        <PromptDialog
          key={active.id}
          entry={active}
          portalContainer={portalContainer}
          onCancel={() => finish(active, false)}
          onConfirm={(input) => finish(active, true, input)}
        />
      )}
    </DialogContext.Provider>
  );
}

function ConfirmDialog({
  entry,
  portalContainer,
  onCancel,
  onConfirm,
}: {
  entry: ConfirmEntry;
  portalContainer: HTMLElement | null | undefined;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { title, description, confirmText, cancelText, destructive } = entry.options;
  return (
    <AlertDialog
      open
      onOpenChange={(open) => {
        if (!open) onCancel();
      }}
    >
      <AlertDialogContent portalContainer={portalContainer}>
        <AlertDialogHeader>
          <AlertDialogTitle>{title}</AlertDialogTitle>
          {description && <AlertDialogDescription>{description}</AlertDialogDescription>}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{cancelText ?? "取消"}</AlertDialogCancel>
          <AlertDialogAction variant={destructive ? "destructive" : "default"} onClick={onConfirm}>
            {confirmText ?? "确认"}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function PromptDialog({
  entry,
  portalContainer,
  onCancel,
  onConfirm,
}: {
  entry: PromptEntry;
  portalContainer: HTMLElement | null | undefined;
  onCancel: () => void;
  onConfirm: (value: string) => void;
}) {
  const {
    title,
    description,
    label,
    defaultValue,
    placeholder,
    confirmText,
    cancelText,
    required,
    multiline,
    validate,
  } = entry.options;
  const [input, setInput] = useState(defaultValue ?? "");
  const [error, setError] = useState<string | null>(null);
  const inputId = useId();

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (required && !input.trim()) {
      setError("请填写内容");
      return;
    }
    const validationError = validate?.(input) ?? null;
    if (validationError) {
      setError(validationError);
      return;
    }
    onConfirm(input);
  }

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onCancel();
      }}
    >
      <DialogContent portalContainer={portalContainer}>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>{title}</DialogTitle>
            {description && <DialogDescription>{description}</DialogDescription>}
          </DialogHeader>
          <label htmlFor={inputId} className="grid gap-2">
            <span className="text-sm font-medium">{label ?? "内容"}</span>
            {multiline ? (
              <textarea
                id={inputId}
                rows={4}
                autoFocus
                value={input}
                placeholder={placeholder}
                onChange={(event) => {
                  setInput(event.target.value);
                  setError(null);
                }}
                className="min-h-24 w-full rounded-[9px] border border-[var(--edge)] bg-[var(--surface)] px-3 py-2.5 text-sm text-[var(--ink)] outline-none transition-[border-color,box-shadow] focus:border-[var(--accent)] focus:shadow-[0_0_0_3px_var(--ring)]"
              />
            ) : (
              <input
                id={inputId}
                autoFocus
                value={input}
                placeholder={placeholder}
                onChange={(event) => {
                  setInput(event.target.value);
                  setError(null);
                }}
              />
            )}
          </label>
          {error && (
            <p role="alert" className="text-sm negative">
              {error}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onCancel}>
              {cancelText ?? "取消"}
            </Button>
            <Button type="submit" disabled={required && !input.trim()}>
              {confirmText ?? "确认"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
