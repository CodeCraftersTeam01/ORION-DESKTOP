import React, { useEffect, useRef, useState, useCallback } from 'react';

const REACTIONS = ['happy', 'wink', 'love', 'excited'];

export default function OrionMascot({ isTyping = false, isGenerating = false }) {
  const rootRef = useRef(null);
  const rafRef = useRef(null);
  const targetLookRef = useRef({ x: 0, y: 0 });
  const currentLookRef = useRef({ x: 0, y: 0 });
  const eyeGroupRef = useRef(null);
  const bodyGroupRef = useRef(null);
  const antennaGroupRef = useRef(null);

  const [isBlinking, setIsBlinking] = useState(false);
  const [isHovered, setIsHovered] = useState(false);
  const [isIdleWaving, setIsIdleWaving] = useState(false);
  const [reaction, setReaction] = useState(null); // null | 'happy' | 'wink' | 'love' | 'excited'
  const [reactionTick, setReactionTick] = useState(0);
  const reactionIdxRef = useRef(0);
  const reactionTimerRef = useRef(null);

  // Natural organic blinking (with occasional cute double-blink)
  useEffect(() => {
    let timeoutId;
    let blinkEndId;
    let doubleBlinkId;
    let active = true;

    const scheduleBlink = () => {
      const delay = 2600 + Math.random() * 2800;
      timeoutId = setTimeout(() => {
        if (!active) return;
        setIsBlinking(true);
        blinkEndId = setTimeout(() => {
          if (!active) return;
          setIsBlinking(false);
          if (Math.random() < 0.25) {
            doubleBlinkId = setTimeout(() => {
              if (!active) return;
              setIsBlinking(true);
              setTimeout(() => {
                if (active) setIsBlinking(false);
              }, 115);
            }, 140);
          }
          scheduleBlink();
        }, 125);
      }, delay);
    };

    scheduleBlink();
    return () => {
      active = false;
      clearTimeout(timeoutId);
      clearTimeout(blinkEndId);
      clearTimeout(doubleBlinkId);
    };
  }, []);

  // Periodic friendly wave (arms rest DOWN most of the time, occasionally lift to wave then lower!)
  useEffect(() => {
    let startId;
    let endId;
    let active = true;

    const scheduleWave = (firstDelay) => {
      const delay = firstDelay ?? (5500 + Math.random() * 5500);
      startId = setTimeout(() => {
        if (!active) return;
        setIsIdleWaving(true);
        endId = setTimeout(() => {
          if (!active) return;
          setIsIdleWaving(false);
          scheduleWave();
        }, 1700);
      }, delay);
    };

    // Greet once shortly after appearing, then rest arms down and wave occasionally
    scheduleWave(1100);
    return () => {
      active = false;
      clearTimeout(startId);
      clearTimeout(endId);
    };
  }, []);

  // Look down attentively toward composer when user is typing
  useEffect(() => {
    if (isTyping) {
      targetLookRef.current = { x: 0, y: 0.72 };
    } else if (!isHovered) {
      targetLookRef.current = { x: 0, y: 0 };
    }
  }, [isTyping, isHovered]);

  // Smooth spring-like cursor tracking via ON-DEMAND sleeping RAF (0% CPU when pointer is still)
  const wakeRafRef = useRef(null);

  useEffect(() => {
    const reducedMotion =
      typeof window !== 'undefined' &&
      window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    if (reducedMotion) return undefined;

    const tick = () => {
      const cur = currentLookRef.current;
      const tgt = targetLookRef.current;
      const dx = tgt.x - cur.x;
      const dy = tgt.y - cur.y;

      if (Math.abs(dx) < 0.004 && Math.abs(dy) < 0.004) {
        cur.x = tgt.x;
        cur.y = tgt.y;
        rafRef.current = null;
      } else {
        cur.x += dx * 0.16;
        cur.y += dy * 0.16;
        rafRef.current = window.requestAnimationFrame(tick);
      }

      if (eyeGroupRef.current) {
        const ex = (cur.x * 7.5).toFixed(2);
        const ey = (cur.y * 5.2).toFixed(2);
        eyeGroupRef.current.setAttribute('transform', `translate(${ex}, ${ey})`);
      }
      if (bodyGroupRef.current) {
        const bx = (cur.x * 2.4).toFixed(2);
        const by = (cur.y * 1.8).toFixed(2);
        const rot = (cur.x * 4.2).toFixed(2);
        bodyGroupRef.current.setAttribute(
          'transform',
          `translate(${bx}, ${by}) rotate(${rot} 100 108)`
        );
      }
      if (antennaGroupRef.current) {
        const aRot = (-cur.x * 8.5).toFixed(2);
        antennaGroupRef.current.setAttribute('transform', `rotate(${aRot} 100 56)`);
      }
    };

    const wake = () => {
      if (rafRef.current === null) {
        rafRef.current = window.requestAnimationFrame(tick);
      }
    };
    wakeRafRef.current = wake;

    const onPointerMove = (e) => {
      const el = rootRef.current;
      if (!el) return;
      const rect = el.getBoundingClientRect();
      const cx = rect.left + rect.width / 2;
      const cy = rect.top + rect.height / 2;
      const dx = (e.clientX - cx) / Math.max(220, window.innerWidth * 0.35);
      const dy = (e.clientY - cy) / Math.max(180, window.innerHeight * 0.35);
      targetLookRef.current = {
        x: Math.max(-1, Math.min(1, dx)),
        y: Math.max(-1, Math.min(1, dy)),
      };
      wake();
    };

    const onPointerLeave = () => {
      targetLookRef.current = { x: 0, y: isTyping ? 0.72 : 0 };
      wake();
    };

    window.addEventListener('pointermove', onPointerMove, { passive: true });
    window.addEventListener('pointerleave', onPointerLeave, { passive: true });
    wake();

    return () => {
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerleave', onPointerLeave);
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
    };
  }, [isTyping]);

  useEffect(() => {
    return () => {
      if (reactionTimerRef.current) clearTimeout(reactionTimerRef.current);
    };
  }, []);

  const triggerReaction = useCallback(() => {
    const next = REACTIONS[reactionIdxRef.current % REACTIONS.length];
    reactionIdxRef.current += 1;
    setReaction(next);
    setReactionTick((t) => t + 1);
    if (reactionTimerRef.current) clearTimeout(reactionTimerRef.current);
    reactionTimerRef.current = setTimeout(() => {
      setReaction(null);
    }, next === 'excited' ? 1500 : 1300);
  }, []);

  const handleKeyDown = (e) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      triggerReaction();
    }
  };

  const isHappyEyes = reaction === 'happy' || reaction === 'excited';
  const isWink = reaction === 'wink';
  const isLove = reaction === 'love';

  // Arms dynamically lift when waving, hovering, or reacting — otherwise rest comfortably DOWN!
  const isRightArmUp = !isTyping && (isHovered || isIdleWaving || Boolean(reaction));
  const isLeftArmUp = reaction === 'happy' || reaction === 'excited' || reaction === 'love';

  return (
    <div
      ref={rootRef}
      role="button"
      tabIndex={0}
      aria-label="Orion Mascot — klik untuk menyapa"
      title="Klik untuk berinteraksi dengan Orion!"
      className={[
        'orion-mascot-stage',
        isHovered ? 'is-hovered' : '',
        isTyping ? 'is-typing' : '',
        isGenerating ? 'is-generating' : '',
        isRightArmUp ? 'is-right-arm-up' : '',
        isLeftArmUp ? 'is-left-arm-up' : '',
        reaction ? `is-react-${reaction}` : '',
      ]
        .filter(Boolean)
        .join(' ')}
      onMouseEnter={() => setIsHovered(true)}
      onMouseLeave={() => setIsHovered(false)}
      onClick={triggerReaction}
      onKeyDown={handleKeyDown}
    >
      {/* Cute floating reaction sparkles */}
      {reaction && (
        <div key={reactionTick} className="orion-mascot-sparkles" aria-hidden="true">
          <span className="mascot-spark s1">{isLove ? '♥' : '✦'}</span>
          <span className="mascot-spark s2">{isLove ? '♥' : '✧'}</span>
          <span className="mascot-spark s3">✦</span>
        </div>
      )}

      <svg
        viewBox="0 0 200 185"
        className="orion-mascot-svg"
        xmlns="http://www.w3.org/2000/svg"
        aria-hidden="true"
      >
        <defs>
          {/* High-contrast satin graphite 3D body so mascot pops clearly on dark background */}
          <radialGradient id="mascotBodyGrad" cx="34%" cy="20%" r="82%" fx="28%" fy="15%">
            <stop offset="0%" stopColor="#666c7c" />
            <stop offset="28%" stopColor="#3c404c" />
            <stop offset="68%" stopColor="#22252e" />
            <stop offset="100%" stopColor="#14161c" />
          </radialGradient>

          {/* Crisp studio rim highlight around body */}
          <linearGradient id="mascotTopRim" x1="0%" y1="0%" x2="0%" y2="100%">
            <stop offset="0%" stopColor="#ffffff" stopOpacity="0.48" />
            <stop offset="35%" stopColor="#cbd5e1" stopOpacity="0.18" />
            <stop offset="100%" stopColor="#94a3b8" stopOpacity="0.08" />
          </linearGradient>

          {/* Satin graphite arm gradients (symmetric downward resting arms) */}
          <radialGradient id="mascotArmLeftGrad" cx="35%" cy="25%" r="78%">
            <stop offset="0%" stopColor="#606675" />
            <stop offset="45%" stopColor="#323642" />
            <stop offset="100%" stopColor="#16181f" />
          </radialGradient>

          <radialGradient id="mascotArmRightGrad" cx="65%" cy="25%" r="78%">
            <stop offset="0%" stopColor="#646a7a" />
            <stop offset="45%" stopColor="#353946" />
            <stop offset="100%" stopColor="#16181f" />
          </radialGradient>

          {/* Glowing white antenna orb */}
          <radialGradient id="mascotOrbGrad" cx="38%" cy="32%" r="65%">
            <stop offset="0%" stopColor="#ffffff" />
            <stop offset="68%" stopColor="#eef2f8" />
            <stop offset="100%" stopColor="#cbd5e1" />
          </radialGradient>

          {/* Soft ambient backlight halo behind mascot for crisp silhouette separation */}
          <radialGradient id="mascotBackHalo" cx="50%" cy="52%" r="50%">
            <stop offset="0%" stopColor="#94a3b8" stopOpacity="0.22" />
            <stop offset="55%" stopColor="#64748b" stopOpacity="0.08" />
            <stop offset="100%" stopColor="#64748b" stopOpacity="0" />
          </radialGradient>

          {/* Lightweight radial glow gradients (10x faster than feGaussianBlur in WKWebView) */}
          <radialGradient id="mascotOrbAura" cx="50%" cy="50%" r="50%">
            <stop offset="0%" stopColor="#ffffff" stopOpacity="0.6" />
            <stop offset="55%" stopColor="#e2e8f0" stopOpacity="0.18" />
            <stop offset="100%" stopColor="#ffffff" stopOpacity="0" />
          </radialGradient>

          <radialGradient id="mascotEyeAura" cx="50%" cy="50%" r="50%">
            <stop offset="0%" stopColor="#ffffff" stopOpacity="0.38" />
            <stop offset="100%" stopColor="#ffffff" stopOpacity="0" />
          </radialGradient>

          {/* Floor ambient shadow */}
          <radialGradient id="mascotShadowGrad" cx="50%" cy="50%" r="50%">
            <stop offset="0%" stopColor="#000000" stopOpacity="0.52" />
            <stop offset="100%" stopColor="#000000" stopOpacity="0" />
          </radialGradient>
        </defs>

        {/* Soft Studio Backlight Halo (separates mascot cleanly from dark bg without any border) */}
        <circle cx="100" cy="102" r="78" fill="url(#mascotBackHalo)" />

        {/* Ground Shadow (breathes with float) */}
        <ellipse
          cx="100"
          cy="173"
          rx="48"
          ry="7.5"
          fill="url(#mascotShadowGrad)"
          className="mascot-ground-shadow"
        />

        {/* Floating Mascot Assembly */}
        <g className="mascot-float-group">
          <g ref={bodyGroupRef}>
            {/* Left Arm (rests DOWN by default, lifts up on excited/happy/love click!) */}
            <g className="mascot-arm-left-pivot">
              <g className="mascot-arm-left-wave">
                <path
                  d="M 46 105 C 32 108, 22 122, 24 139 C 25 148, 35 151, 41 143 C 45 137, 45 126, 48 119 Z"
                  fill="url(#mascotArmLeftGrad)"
                  stroke="rgba(255,255,255,0.16)"
                  strokeWidth="1.1"
                />
              </g>
            </g>

            {/* Right Arm (rests DOWN by default, smoothly raises up to wave on hover/greet/click!) */}
            <g className="mascot-arm-right-pivot">
              <g className="mascot-arm-right-wave">
                <path
                  d="M 154 105 C 168 108, 178 122, 176 139 C 175 148, 165 151, 159 143 C 155 137, 155 126, 152 119 Z"
                  fill="url(#mascotArmRightGrad)"
                  stroke="rgba(255,255,255,0.18)"
                  strokeWidth="1.1"
                />
              </g>
            </g>

            {/* Antenna Assembly */}
            <g ref={antennaGroupRef} className="mascot-antenna">
              <path
                d="M 89 58 C 89 51, 111 51, 111 58 Z"
                fill="#3b404d"
              />
              <rect x="97.6" y="33" width="4.8" height="23" rx="2.4" fill="#464b59" />
              <rect x="98.6" y="34" width="1.4" height="20" rx="0.7" fill="#94a3b8" opacity="0.65" />
              <circle cx="100" cy="26" r="20" fill="url(#mascotOrbAura)" className="mascot-antenna-orb" />
              <circle
                cx="100"
                cy="26"
                r="10.5"
                fill="url(#mascotOrbGrad)"
                className="mascot-antenna-orb"
              />
            </g>

            {/* Main Rounded-Square Satin Graphite 3D Head/Body */}
            <rect
              x="46"
              y="56"
              width="108"
              height="96"
              rx="29"
              ry="29"
              fill="url(#mascotBodyGrad)"
            />
            {/* Crisp Studio Rim Sheen */}
            <rect
              x="46.9"
              y="56.9"
              width="106.2"
              height="94.2"
              rx="28.2"
              ry="28.2"
              fill="none"
              stroke="url(#mascotTopRim)"
              strokeWidth="1.8"
            />

            {/* Expressive Glowing White Eyes */}
            <g ref={eyeGroupRef}>
              {(isHappyEyes || isLove) && (
                <g className="mascot-blush" opacity="0.6">
                  <ellipse cx="64" cy="121" rx="7.5" ry="4" fill={isLove ? '#f472b6' : '#60a5fa'} />
                  <ellipse cx="136" cy="121" rx="7.5" ry="4" fill={isLove ? '#f472b6' : '#60a5fa'} />
                </g>
              )}

              {/* Left Eye */}
              <g
                className={`mascot-eye mascot-eye-left ${isBlinking && !isHappyEyes && !isLove ? 'is-blinking' : ''}`}
              >
                <ellipse cx="78" cy="103.5" rx="19" ry="23" fill="url(#mascotEyeAura)" />
                {isHappyEyes ? (
                  <path
                    d="M 67 109 Q 79 92 91 109"
                    fill="none"
                    stroke="#ffffff"
                    strokeWidth="7"
                    strokeLinecap="round"
                  />
                ) : isLove ? (
                  <path
                    d="M 79 116 C 79 116, 66 107, 66 99 C 66 94, 70 91, 74 91 C 76.8 91, 78.3 92.8, 79 94.5 C 79.7 92.8, 81.2 91, 84 91 C 88 91, 92 94, 92 99 C 92 107, 79 116, 79 116 Z"
                    fill="#ffffff"
                  />
                ) : (
                  <rect
                    x="67"
                    y="87"
                    width="22"
                    height="33"
                    rx="10"
                    ry="10"
                    fill="#ffffff"
                  />
                )}
              </g>

              {/* Right Eye */}
              <g
                className={`mascot-eye mascot-eye-right ${(isBlinking || isWink) && !isHappyEyes && !isLove ? 'is-blinking' : ''}`}
              >
                <ellipse cx="122" cy="103.5" rx="19" ry="23" fill="url(#mascotEyeAura)" />
                {isHappyEyes ? (
                  <path
                    d="M 109 109 Q 121 92 133 109"
                    fill="none"
                    stroke="#ffffff"
                    strokeWidth="7"
                    strokeLinecap="round"
                  />
                ) : isLove ? (
                  <path
                    d="M 121 116 C 121 116, 108 107, 108 99 C 108 94, 112 91, 116 91 C 118.8 91, 120.3 92.8, 121 94.5 C 121.7 92.8, 123.2 91, 126 91 C 130 91, 134 94, 134 99 C 134 107, 121 116, 121 116 Z"
                    fill="#ffffff"
                  />
                ) : (
                  <rect
                    x="111"
                    y="87"
                    width="22"
                    height="33"
                    rx="10"
                    ry="10"
                    fill="#ffffff"
                  />
                )}
              </g>
            </g>
          </g>
        </g>
      </svg>
    </div>
  );
}
