import { useId, type ReactElement } from "react";
import { getProviderLogoSvg } from "../lib/providerIcons";

export type ProviderMarkSize = "sm" | "md";

export interface IProviderMarkProps {
  providerId: string;
  size?: ProviderMarkSize;
}

export function ProviderMark({ providerId, size = "md" }: IProviderMarkProps): ReactElement {
  const uniqueId = useId();
  const svg = getProviderLogoSvg(providerId, uniqueId);
  const sizeClass = size === "sm" ? "size-4" : "size-7";

  if (!svg) {
    return (
      <span
        data-testid="ProviderMark"
        className={`mark inline-grid shrink-0 place-items-center font-bold ${sizeClass}`}
        aria-hidden="true"
      >
        {providerId.slice(0, 1).toUpperCase()}
      </span>
    );
  }

  return (
    <span
      data-testid="ProviderMark"
      className={`mark inline-grid shrink-0 place-items-center ${sizeClass}`}
      aria-hidden="true"
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  );
}
