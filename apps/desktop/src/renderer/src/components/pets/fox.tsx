import type React from "react";
import { Eyes, Mouth, PetSvg } from "./face";
import type { PetProps } from "./types";

export function FoxPet({ state, size }: PetProps): React.JSX.Element {
  return (
    <PetSvg state={state} size={size} style={{ color: "#7c2d12" }}>
      <polygon
        points="14,20 22,6 30,20"
        fill="#fb923c"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinejoin="round"
      />
      <polygon
        points="34,20 42,6 50,20"
        fill="#fb923c"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinejoin="round"
      />
      <ellipse
        cx="32"
        cy="34"
        rx="18"
        ry="16"
        fill="#fb923c"
        stroke="currentColor"
        strokeWidth="2.2"
      />
      <ellipse cx="32" cy="40" rx="9" ry="7" fill="#fed7aa" />
      <Eyes mood={state} cy={30} spacing={7} />
      <Mouth mood={state} cy={40} cx={32} width={5} />
    </PetSvg>
  );
}
