import type React from "react";
import { useEffect, useRef } from "react";

export function MatrixRain(): React.JSX.Element | null {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const reduced = window.matchMedia(
      "(prefers-reduced-motion: reduce)",
    ).matches;
    if (reduced) return;
    const context = canvas.getContext("2d");
    if (!context) return;

    let raf = 0;
    let width = 0;
    let height = 0;
    let columns = 0;
    const fontSize = 14;
    let drops: number[] = [];
    const chars =
      "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

    const resize = (): void => {
      width = canvas.width = window.innerWidth;
      height = canvas.height = window.innerHeight;
      columns = Math.floor(width / fontSize);
      drops = Array.from(
        { length: columns },
        () => (Math.random() * height) / fontSize,
      );
    };
    resize();
    window.addEventListener("resize", resize);

    const draw = (): void => {
      context.fillStyle = "rgba(0, 0, 0, 0.06)";
      context.fillRect(0, 0, width, height);
      context.fillStyle = "rgba(34, 197, 94, 0.55)";
      context.font = `${fontSize}px monospace`;
      for (let i = 0; i < drops.length; i += 1) {
        const text = chars[Math.floor(Math.random() * chars.length)] ?? "0";
        context.fillText(text, i * fontSize, drops[i]! * fontSize);
        if (drops[i]! * fontSize > height && Math.random() > 0.975)
          drops[i] = 0;
        drops[i] = (drops[i] ?? 0) + 1;
      }
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);

    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("resize", resize);
    };
  }, []);

  return (
    <canvas
      ref={canvasRef}
      aria-hidden
      className="pointer-events-none fixed inset-0 z-0 opacity-[0.18]"
    />
  );
}
