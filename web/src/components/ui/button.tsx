import { Slot } from "@radix-ui/react-slot";
import { cva, type VariantProps } from "class-variance-authority";
import type { ComponentProps } from "react";

export const buttonVariants = cva(
  "inline-flex items-center justify-center gap-2 rounded-lg font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed",
  {
    variants: {
      variant: {
        default: "btn-primary px-4 py-2.5",
        outline: "btn-outline px-4 py-2",
        ghost: "btn-ghost p-2",
        link: "btn-link hover:underline",
        danger: "negative hover:underline",
        destructive: "bg-[var(--negative)] text-[var(--surface)] px-4 py-2.5 hover:opacity-90",
      },
    },
    defaultVariants: { variant: "default" },
  },
);
export function Button({
  asChild,
  variant,
  className,
  ...props
}: ComponentProps<"button"> & VariantProps<typeof buttonVariants> & { asChild?: boolean }) {
  const Comp = asChild ? Slot : "button";
  return <Comp data-slot="button" className={buttonVariants({ variant, className })} {...props} />;
}
