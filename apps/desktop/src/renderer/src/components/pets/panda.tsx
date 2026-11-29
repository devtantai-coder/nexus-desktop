import type React from "react";
import { Eyes, Mouth, PetSvg } from "./face";
import type { PetProps } from "./types";

export function PandaPet({ state, size }: PetProps): React.JSX.Element {
  return (
    <PetSvg state={state} size={size} style={{ color: "#1f2937" }}>
      <circle cx="18" cy="16" r="6" fill="#1f2937" />
      <circle cx="46" cy="16" r="6" fill="#1f2937" />
      <ellipse
        cx="32"
        cy="34"
        rx="18"
        ry="17"
        fill="#f9fafb"
        stroke="currentColor"
        strokeWidth="2.2"
      />
      <ellipse cx="24" cy="30" rx="6" ry="5" fill="#1f2937" />
      <ellipse cx="40" cy="30" rx="6" ry="5" fill="#1f2937" />
      <Eyes mood={state} cy={30} spacing={8} />
      <ellipse cx="32" cy="40" rx="5" ry="3.5" fill="#1f2937" />
      <Mouth mood={state} cy={46} cx={32} width={4} />
    </PetSvg>
  );
}
