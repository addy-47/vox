import { memo } from "react";

/**
 * Atmospheric celestial halo rendered behind the Orb during Search / Recall
 * Mode: one unblurred radial gradient (GPU-cheap, no filter passes over the
 * live orb canvas) plus two static framing rings.
 */
export const SearchModeOrbHalo = memo(() => {
  return (
    <>
      <div
        className="absolute inset-x-[-6%] top-[30%] h-[68%] pointer-events-none transform-gpu animate-[vox-halo-breathe_7s_ease-in-out_infinite]"
        style={{
          background:
            "radial-gradient(ellipse 72% 58% at 50% 55%, rgba(var(--accent),0.20) 0%, rgba(var(--accent-complementary),0.08) 52%, transparent 78%)",
          WebkitMaskImage:
            "linear-gradient(to bottom, transparent 0%, rgba(0,0,0,0.4) 18%, black 42%, black 78%, transparent 100%)",
          maskImage:
            "linear-gradient(to bottom, transparent 0%, rgba(0,0,0,0.4) 18%, black 42%, black 78%, transparent 100%)",
        }}
      />

      {/* ── Static celestial chronos framing ring ── */}
      <div className="absolute inset-[-4%] rounded-full border border-dashed border-[rgba(var(--accent),0.20)] opacity-35 pointer-events-none" />

      {/* ── Outer static framing orbit ring ── */}
      <div className="absolute inset-[-14%] rounded-full border border-[rgba(var(--accent),0.08)] opacity-25 pointer-events-none" />
    </>
  );
});

SearchModeOrbHalo.displayName = "SearchModeOrbHalo";
