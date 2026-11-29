import type React from "react";
import { Eyes, Mouth, PetSvg } from "./face";
import type { PetProps } from "./types";

export function PenguinPet({ state, size }: PetProps): React.JSX.Element {
  return (
    <PetSvg state={state} size={size} style={{ color: "#0f172a" }}>
      <ellipse
        cx="32"
        cy="34"
        rx="17"
        ry="20"
        fill="#0f172a"
        stroke="currentColor"
        strokeWidth="2.2"
      />
      <ellipse cx="32" cy="36" rx="11" ry="14" fill="#f8fafc" />
      <ellipse cx="22" cy="18" rx="4" ry="3" fill="#f97316" />
      <ellipse cx="42" cy="18" rx="4" ry="3" fill="#f97316" />
      <Eyes mood={state} cy={28} spacing={6} />
      <path d="M29 36 l3 4 l3 -4 Z" fill="#f97316" />
      <Mouth mood={state} cy={43} cx={32} width={4} />
    </PetSvg>
  );
}
