import type React from "react";
import { Eyes, Mouth, PetSvg } from "./face";
import type { PetProps } from "./types";

export function OwlPet({ state, size }: PetProps): React.JSX.Element {
  return (
    <PetSvg state={state} size={size} style={{ color: "#78350f" }}>
      <ellipse
        cx="32"
        cy="34"
        rx="18"
        ry="19"
        fill="#d97706"
        stroke="currentColor"
        strokeWidth="2.2"
      />
      <circle
        cx="24"
        cy="30"
        r="7"
        fill="#fffbeb"
        stroke="currentColor"
        strokeWidth="1.5"
      />
      <circle
        cx="40"
        cy="30"
        r="7"
        fill="#fffbeb"
        stroke="currentColor"
        strokeWidth="1.5"
      />
      <Eyes mood={state} cy={30} spacing={8} />
      <path d="M32 38 l-4 6 h8 Z" fill="#fbbf24" />
      <Mouth mood={state} cy={46} cx={32} width={4} />
    </PetSvg>
  );
}
