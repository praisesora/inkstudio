import React, { useRef, useLayoutEffect, useEffect, useMemo, useState } from 'react';
import {
  TransformSession,
  Point2D,
  TransformMode,
  PuppetRigidityMode,
  PuppetMeshDensity,
  PuppetPin,
  CagePoint,
} from '../types/editor';
import {
  FlipHorizontal,
  FlipVertical,
  RotateCcw,
  Trash2,
  Grid,
  ArrowUp,
  ArrowDown,
  PenTool,
  Move,
  Sparkles,
  Check,
} from 'lucide-react';
import {
  renderPerspectiveQuad,
  renderMeshWarp,
  renderDeformedTriangles,
  createDefaultPerspectiveQuad,
  createDefaultMeshPoints,
  computeMeshSubdivisions,
  getPointsBounds,
  getMeshSurfaceBounds,
  evaluateMeshSurface,
  extractCanvasPixelBuffer,
} from '../utils/transformEngine';
import {
  switchTransformSessionMode,
  flipTransformSession,
  resetTransformSession,
} from '../utils/transformModeTransition';
import {
  buildPuppetMesh,
  ensurePuppetMesh,
  getDeformedMeshBounds,
  mapDeformedPointToPuppetRest,
  solvePuppetDeformation,
} from '../utils/puppetWarpEngine';
import {
  buildAutoCagePoints,
  createInitialCageState,
  evaluateCageMesh,
} from '../utils/cageWarpEngine';
import { releaseTemporaryCanvas } from '../utils/tileEngine';
import { useI18n } from '../i18n';

interface TransformOverlayProps {
  session: TransformSession;
  zoom: number;
  rotation: number; // canvas viewport rotation
  flipX?: boolean;
  flipY?: boolean;
  isSpaceDown?: boolean;
  onUpdateSession: (updater: (prev: TransformSession) => TransformSession) => void;
  onApply: () => void;
  onCancel: () => void;
}

const EXPANSION_STEPS = [0, 2, 4, 6, 10, 16, 24] as const;

export const TransformOverlay: React.FC<TransformOverlayProps> = ({
  session,
  zoom,
  rotation: canvasRotation,
  flipX = false,
  flipY = false,
  isSpaceDown = false,
  onUpdateSession,
  onApply,
  onCancel,
}) => {
  const { t, tc } = useI18n();
  const containerRef = useRef<HTMLDivElement>(null);
  const docOriginRef = useRef<HTMLDivElement>(null);
  const previewCanvasRef = useRef<HTMLCanvasElement>(null);
  const activeDragCleanupRef = useRef<(() => void) | null>(null);
  const pinIdCounterRef = useRef(1);
  const cageIdCounterRef = useRef(100);
  const [hoverDocPt, setHoverDocPt] = useState<Point2D | null>(null);

  useEffect(() => {
    return () => {
      if (activeDragCleanupRef.current) {
        activeDragCleanupRef.current();
      }
    };
  }, []);

  // Release superseded intermediate baked canvases after commit (React StrictMode safe)
  useEffect(() => {
    const retired = session.retiredCanvases;
    if (!retired || retired.length === 0) return;
    for (const canvas of retired) {
      releaseTemporaryCanvas(canvas);
    }
  }, [session.retiredCanvases]);

  const mode: TransformMode = session.mode || 'affine';

  // Ensure perspectiveQuad exists
  const quad: [Point2D, Point2D, Point2D, Point2D] = useMemo(() => {
    if (session.perspectiveQuad) return session.perspectiveQuad;
    return createDefaultPerspectiveQuad(
      session.x,
      session.y,
      session.width,
      session.height,
      session.rotation,
      session.flipH,
      session.flipV
    );
  }, [
    session.perspectiveQuad,
    session.x,
    session.y,
    session.width,
    session.height,
    session.rotation,
    session.flipH,
    session.flipV,
  ]);

  // Ensure meshPoints exists
  const meshPoints: Point2D[][] = useMemo(() => {
    if (session.meshPoints) return session.meshPoints;
    const cols = session.meshCols || 4;
    const rows = session.meshRows || 4;
    return createDefaultMeshPoints(quad, cols, rows);
  }, [session.meshPoints, quad, session.meshCols, session.meshRows]);

  // Resolve Puppet mesh & live ARAP deformation
  const puppetMesh = useMemo(() => {
    if (mode !== 'puppet' || !session.sourceCanvas) return null;
    const srcPixels = session.sourcePixels ?? extractCanvasPixelBuffer(session.sourceCanvas) ?? undefined;
    return ensurePuppetMesh(
      session.puppet,
      srcPixels,
      session.sourceCanvas.width,
      session.sourceCanvas.height,
      quad
    );
  }, [mode, session.puppet, session.sourcePixels, session.sourceCanvas, quad]);

  const puppetSolved = useMemo(() => {
    if (mode !== 'puppet' || !puppetMesh) return null;
    return solvePuppetDeformation(
      puppetMesh,
      session.puppet?.pins ?? [],
      session.puppet?.rigidity ?? 'normal'
    );
  }, [mode, puppetMesh, session.puppet?.pins, session.puppet?.rigidity]);

  // Resolve Cage state & live MVC mesh evaluation
  const cageState = useMemo(() => {
    if (mode !== 'cage' || !session.sourceCanvas) return null;
    if (session.cage) return session.cage;
    const srcPixels = session.sourcePixels ?? extractCanvasPixelBuffer(session.sourceCanvas) ?? undefined;
    return createInitialCageState(
      srcPixels,
      session.sourceCanvas.width,
      session.sourceCanvas.height,
      quad
    );
  }, [mode, session.cage, session.sourcePixels, session.sourceCanvas, quad]);

  const cageEval = useMemo(() => {
    if (mode !== 'cage' || !cageState || !session.sourceCanvas) return null;
    return evaluateCageMesh(
      session.sourceCanvas.width,
      session.sourceCanvas.height,
      quad,
      cageState,
      false
    );
  }, [mode, cageState, session.sourceCanvas, quad]);

  // Compute bounding box for current transform mode
  const nonAffineBounds = useMemo(() => {
    if (mode === 'perspective') {
      return getPointsBounds(quad);
    }
    if (mode === 'mesh') {
      return getMeshSurfaceBounds(meshPoints, 6);
    }
    if (mode === 'puppet' && puppetSolved) {
      return getDeformedMeshBounds(puppetSolved.x, puppetSolved.y);
    }
    if (mode === 'cage' && cageEval) {
      return getDeformedMeshBounds(cageEval.deformedX, cageEval.deformedY);
    }
    if (session.rotation) {
      const cx = session.x + session.width / 2;
      const cy = session.y + session.height / 2;
      const hw = session.width / 2;
      const hh = session.height / 2;
      const rad = (session.rotation * Math.PI) / 180;
      const cos = Math.cos(rad);
      const sin = Math.sin(rad);
      const corners: Point2D[] = [
        { x: -hw, y: -hh },
        { x: hw, y: -hh },
        { x: hw, y: hh },
        { x: -hw, y: hh },
      ].map((p) => ({
        x: cx + p.x * cos - p.y * sin,
        y: cy + p.x * sin + p.y * cos,
      }));
      return getPointsBounds(corners);
    }
    return {
      minX: session.x,
      minY: session.y,
      maxX: session.x + session.width,
      maxY: session.y + session.height,
      width: session.width,
      height: session.height,
    };
  }, [
    mode,
    quad,
    meshPoints,
    puppetSolved,
    cageEval,
    session.x,
    session.y,
    session.width,
    session.height,
    session.rotation,
  ]);

  // Draw affine preview only when entering affine mode or when sourceCanvas changes
  useLayoutEffect(() => {
    if (mode !== 'affine') return;
    const canvas = previewCanvasRef.current;
    if (!canvas || !session.sourceCanvas) return;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const sw = session.sourceCanvas.width;
    const sh = session.sourceCanvas.height;
    if (canvas.width !== sw) canvas.width = sw;
    if (canvas.height !== sh) canvas.height = sh;
    ctx.clearRect(0, 0, sw, sh);
    ctx.drawImage(session.sourceCanvas, 0, 0);
  }, [mode, session.sourceCanvas]);

  // Draw perspective / mesh / puppet / cage warp preview synchronously
  useLayoutEffect(() => {
    if (mode === 'affine') return;
    const canvas = previewCanvasRef.current;
    if (!canvas || !session.sourceCanvas) return;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const bw = Math.max(1, nonAffineBounds.width);
    const bh = Math.max(1, nonAffineBounds.height);
    if (canvas.width !== bw) canvas.width = bw;
    if (canvas.height !== bh) canvas.height = bh;
    ctx.clearRect(0, 0, bw, bh);

    if (mode === 'perspective') {
      const localQuad: [Point2D, Point2D, Point2D, Point2D] = [
        { x: quad[0].x - nonAffineBounds.minX, y: quad[0].y - nonAffineBounds.minY },
        { x: quad[1].x - nonAffineBounds.minX, y: quad[1].y - nonAffineBounds.minY },
        { x: quad[2].x - nonAffineBounds.minX, y: quad[2].y - nonAffineBounds.minY },
        { x: quad[3].x - nonAffineBounds.minX, y: quad[3].y - nonAffineBounds.minY },
      ];
      renderPerspectiveQuad(ctx, session.sourceCanvas, localQuad, 24);
    } else if (mode === 'mesh') {
      const localMesh: Point2D[][] = meshPoints.map((row) =>
        row.map((pt) => ({
          x: pt.x - nonAffineBounds.minX,
          y: pt.y - nonAffineBounds.minY,
        }))
      );
      const subPerCell = computeMeshSubdivisions(
        session.sourceCanvas.width,
        session.sourceCanvas.height,
        localMesh,
        false
      );
      renderMeshWarp(ctx, session.sourceCanvas, localMesh, subPerCell);
    } else if (mode === 'puppet' && puppetMesh && puppetSolved) {
      const n = puppetSolved.x.length;
      const localX = new Float32Array(n);
      const localY = new Float32Array(n);
      const ox = nonAffineBounds.minX;
      const oy = nonAffineBounds.minY;
      for (let i = 0; i < n; i++) {
        localX[i] = puppetSolved.x[i] - ox;
        localY[i] = puppetSolved.y[i] - oy;
      }
      renderDeformedTriangles(
        ctx,
        session.sourceCanvas,
        localX,
        localY,
        puppetMesh.uvX,
        puppetMesh.uvY,
        puppetMesh.triangles,
        puppetSolved.triOrder
      );
    } else if (mode === 'cage' && cageEval) {
      const n = cageEval.deformedX.length;
      const localX = new Float32Array(n);
      const localY = new Float32Array(n);
      const ox = nonAffineBounds.minX;
      const oy = nonAffineBounds.minY;
      for (let i = 0; i < n; i++) {
        localX[i] = cageEval.deformedX[i] - ox;
        localY[i] = cageEval.deformedY[i] - oy;
      }
      renderDeformedTriangles(
        ctx,
        session.sourceCanvas,
        localX,
        localY,
        cageEval.uvX,
        cageEval.uvY,
        cageEval.triangles
      );
    }
  }, [mode, session.sourceCanvas, nonAffineBounds, quad, meshPoints, puppetMesh, puppetSolved, cageEval]);

  // Mode switching handler: preserves all prior edits across mode changes
  const handleSwitchMode = (newMode: TransformMode) => {
    if (newMode === mode) return;
    onUpdateSession((prev) => switchTransformSessionMode(prev, newMode));
  };

  // Mesh resolution change handler
  const handleChangeMeshGrid = (size: number) => {
    onUpdateSession((prev) => {
      const existingMesh = prev.meshPoints || meshPoints;
      const newMesh: Point2D[][] = [];

      for (let r = 0; r < size; r++) {
        const v = size > 1 ? r / (size - 1) : 0;
        const row: Point2D[] = [];
        for (let c = 0; c < size; c++) {
          const u = size > 1 ? c / (size - 1) : 0;
          const evaluated = evaluateMeshSurface(existingMesh, u, v);
          row.push({ x: evaluated.x, y: evaluated.y });
        }
        newMesh.push(row);
      }

      return {
        ...prev,
        meshCols: size,
        meshRows: size,
        meshPoints: newMesh,
      };
    });
  };

  // Convert screen delta to un-rotated, un-flipped canvas coordinates
  const screenDeltaToCanvas = (dxScreen: number, dyScreen: number): { dx: number; dy: number } => {
    const canvasRotRad = (-canvasRotation * Math.PI) / 180;
    const cCos = Math.cos(canvasRotRad);
    const cSin = Math.sin(canvasRotRad);
    const fx = flipX ? -1 : 1;
    const fy = flipY ? -1 : 1;
    return {
      dx: ((dxScreen * cCos - dyScreen * cSin) * fx) / zoom,
      dy: ((dxScreen * cSin + dyScreen * cCos) * fy) / zoom,
    };
  };

  // Convert absolute screen client coords to exact document canvas coordinates
  const clientToCanvas = (clientX: number, clientY: number): Point2D => {
    const originRect = docOriginRef.current?.getBoundingClientRect();
    if (!originRect) return { x: 0, y: 0 };
    const { dx, dy } = screenDeltaToCanvas(clientX - originRect.left, clientY - originRect.top);
    return { x: dx, y: dy };
  };

  // --- Puppet Warp Controls & Handlers ---
  const handleChangePuppetRigidity = (rigidity: PuppetRigidityMode) => {
    onUpdateSession((prev) => {
      const p = prev.puppet;
      if (!p) return prev;
      return { ...prev, puppet: { ...p, rigidity } };
    });
  };

  const handleChangePuppetMeshParams = (density: PuppetMeshDensity, expansion: number) => {
    onUpdateSession((prev) => {
      const p = prev.puppet;
      if (!p) return prev;
      const srcPixels = prev.sourcePixels ?? extractCanvasPixelBuffer(prev.sourceCanvas) ?? undefined;
      const activeQuad =
        prev.perspectiveQuad ||
        createDefaultPerspectiveQuad(
          prev.x,
          prev.y,
          prev.width,
          prev.height,
          prev.rotation,
          prev.flipH,
          prev.flipV
        );
      const nextMesh = buildPuppetMesh(
        srcPixels,
        prev.sourceCanvas.width,
        prev.sourceCanvas.height,
        activeQuad,
        density,
        expansion
      );
      return {
        ...prev,
        puppet: {
          ...p,
          density,
          expansion,
          mesh: nextMesh,
        },
      };
    });
  };

  const handleTogglePuppetShowMesh = () => {
    onUpdateSession((prev) => {
      const p = prev.puppet;
      if (!p) return prev;
      return { ...prev, puppet: { ...p, showMesh: !p.showMesh } };
    });
  };

  const handleDeletePuppetPin = (pinId: string) => {
    onUpdateSession((prev) => {
      const p = prev.puppet;
      if (!p) return prev;
      const nextPins = p.pins.filter((pin) => pin.id !== pinId);
      const nextSelected =
        p.selectedPinId === pinId
          ? nextPins.length > 0
            ? nextPins[nextPins.length - 1].id
            : null
          : p.selectedPinId;
      return {
        ...prev,
        puppet: { ...p, pins: nextPins, selectedPinId: nextSelected },
      };
    });
  };

  const handleClearPuppetPins = () => {
    onUpdateSession((prev) => {
      const p = prev.puppet;
      if (!p) return prev;
      return { ...prev, puppet: { ...p, pins: [], selectedPinId: null } };
    });
  };

  const handleAdjustPinDepth = (pinId: string, delta: number) => {
    onUpdateSession((prev) => {
      const p = prev.puppet;
      if (!p) return prev;
      return {
        ...prev,
        puppet: {
          ...p,
          pins: p.pins.map((pin) =>
            pin.id === pinId ? { ...pin, depth: Math.max(-10, Math.min(10, pin.depth + delta)) } : pin
          ),
        },
      };
    });
  };

  const handleResetPinRotation = (pinId: string) => {
    onUpdateSession((prev) => {
      const p = prev.puppet;
      if (!p) return prev;
      return {
        ...prev,
        puppet: {
          ...p,
          pins: p.pins.map((pin) => (pin.id === pinId ? { ...pin, rotation: 0 } : pin)),
        },
      };
    });
  };

  const startDragPuppetPin = (pin: PuppetPin, e: React.PointerEvent) => {
    if (e.button !== 0 || isSpaceDown) return;
    e.stopPropagation();
    e.preventDefault();

    if (activeDragCleanupRef.current) activeDragCleanupRef.current();

    // Alt+Drag on a pin rotates it directly
    if (e.altKey) {
      startRotatePuppetPin(pin, e);
      return;
    }

    onUpdateSession((prev) =>
      prev.puppet ? { ...prev, puppet: { ...prev.puppet, selectedPinId: pin.id } } : prev
    );

    const startClientX = e.clientX;
    const startClientY = e.clientY;
    const initX = pin.x;
    const initY = pin.y;
    const pinId = pin.id;

    const handlePointerMove = (ev: PointerEvent) => {
      const { dx, dy } = screenDeltaToCanvas(ev.clientX - startClientX, ev.clientY - startClientY);
      let finalDx = dx;
      let finalDy = dy;
      if (ev.shiftKey) {
        if (Math.abs(finalDx) > Math.abs(finalDy)) finalDy = 0;
        else finalDx = 0;
      }
      onUpdateSession((prev) => {
        const p = prev.puppet;
        if (!p) return prev;
        return {
          ...prev,
          puppet: {
            ...p,
            selectedPinId: pinId,
            pins: p.pins.map((item) =>
              item.id === pinId ? { ...item, x: initX + finalDx, y: initY + finalDy } : item
            ),
          },
        };
      });
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  const startRotatePuppetPin = (pin: PuppetPin, e: React.PointerEvent) => {
    if (e.button !== 0 || isSpaceDown) return;
    e.stopPropagation();
    e.preventDefault();

    if (activeDragCleanupRef.current) activeDragCleanupRef.current();

    const pinId = pin.id;
    const initRot = pin.rotation;
    const startDoc = clientToCanvas(e.clientX, e.clientY);
    const startAngle = Math.atan2(startDoc.y - pin.y, startDoc.x - pin.x);

    const handlePointerMove = (ev: PointerEvent) => {
      const curDoc = clientToCanvas(ev.clientX, ev.clientY);
      const dx = curDoc.x - pin.x;
      const dy = curDoc.y - pin.y;
      if (dx * dx + dy * dy < 1e-4) return;
      const curAngle = Math.atan2(dy, dx);
      let deltaDeg = ((curAngle - startAngle) * 180) / Math.PI;
      // Wrap delta smoothly into (-180, 180]
      while (deltaDeg > 180) deltaDeg -= 360;
      while (deltaDeg <= -180) deltaDeg += 360;
      let nextRot = initRot + deltaDeg;
      if (ev.shiftKey) {
        nextRot = Math.round(nextRot / 15) * 15;
      }
      nextRot = Math.max(-180, Math.min(180, Math.round(nextRot * 10) / 10));
      onUpdateSession((prev) => {
        const p = prev.puppet;
        if (!p) return prev;
        return {
          ...prev,
          puppet: {
            ...p,
            selectedPinId: pinId,
            pins: p.pins.map((item) => (item.id === pinId ? { ...item, rotation: nextRot } : item)),
          },
        };
      });
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  const handlePuppetSurfacePointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0 || isSpaceDown || !puppetMesh || !puppetSolved) return;
    e.stopPropagation();
    e.preventDefault();

    const docPt = clientToCanvas(e.clientX, e.clientY);
    const hit = mapDeformedPointToPuppetRest(
      puppetMesh,
      puppetSolved.x,
      puppetSolved.y,
      docPt.x,
      docPt.y
    );

    const maxSnapDist = 28 / Math.max(0.1, zoom);
    if (!hit.inside && hit.distSq > maxSnapDist * maxSnapDist) {
      // Clicked well outside the artwork -> just clear selection
      onUpdateSession((prev) =>
        prev.puppet ? { ...prev, puppet: { ...prev.puppet, selectedPinId: null } } : prev
      );
      return;
    }

    const newPinId = `pin-${Date.now()}-${pinIdCounterRef.current++}`;
    const newPin: PuppetPin = {
      id: newPinId,
      restX: hit.restX,
      restY: hit.restY,
      x: docPt.x,
      y: docPt.y,
      rotation: 0,
      depth: 0,
    };

    onUpdateSession((prev) => {
      const existing = prev.puppet;
      return {
        ...prev,
        puppet: {
          rigidity: existing?.rigidity ?? 'normal',
          density: existing?.density ?? 'normal',
          expansion: existing?.expansion ?? 6,
          showMesh: existing?.showMesh ?? true,
          mesh: existing?.mesh ?? puppetMesh,
          pins: [...(existing?.pins ?? []), newPin],
          selectedPinId: newPinId,
        },
      };
    });

    // Immediately enable fluid click-and-drag after placing pin (with small 3px deadzone)
    if (activeDragCleanupRef.current) activeDragCleanupRef.current();
    const startClientX = e.clientX;
    const startClientY = e.clientY;
    let dragged = false;

    const handlePointerMove = (ev: PointerEvent) => {
      const distScreen = Math.hypot(ev.clientX - startClientX, ev.clientY - startClientY);
      if (!dragged && distScreen < 3) return;
      dragged = true;
      const { dx, dy } = screenDeltaToCanvas(ev.clientX - startClientX, ev.clientY - startClientY);
      onUpdateSession((prev) => {
        const p = prev.puppet;
        if (!p) return prev;
        return {
          ...prev,
          puppet: {
            ...p,
            pins: p.pins.map((item) =>
              item.id === newPinId ? { ...item, x: newPin.x + dx, y: newPin.y + dy } : item
            ),
          },
        };
      });
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  // --- Cage Transform Controls & Handlers ---
  const handleSetCagePhase = (phase: 'edit' | 'deform') => {
    onUpdateSession((prev) => {
      const c = prev.cage ?? cageState;
      if (!c) return prev;
      if (phase === 'deform' && c.points.length < 3) return prev;
      return {
        ...prev,
        cage: {
          ...c,
          phase,
          closed: phase === 'deform' ? true : c.closed,
        },
      };
    });
  };

  const handleStartRedrawCage = () => {
    onUpdateSession((prev) => ({
      ...prev,
      cage: {
        points: [],
        closed: false,
        phase: 'edit',
        selectedPointId: null,
        showMesh: prev.cage?.showMesh ?? false,
      },
    }));
  };

  const handleAutoFitCage = () => {
    onUpdateSession((prev) => {
      const srcPixels = prev.sourcePixels ?? extractCanvasPixelBuffer(prev.sourceCanvas) ?? undefined;
      const activeQuad =
        prev.perspectiveQuad ||
        createDefaultPerspectiveQuad(
          prev.x,
          prev.y,
          prev.width,
          prev.height,
          prev.rotation,
          prev.flipH,
          prev.flipV
        );
      return {
        ...prev,
        cage: {
          points: buildAutoCagePoints(
            srcPixels,
            prev.sourceCanvas.width,
            prev.sourceCanvas.height,
            activeQuad
          ),
          closed: true,
          phase: 'deform',
          selectedPointId: null,
          showMesh: prev.cage?.showMesh ?? false,
        },
      };
    });
  };

  const handleToggleCageMesh = () => {
    onUpdateSession((prev) => {
      const c = prev.cage ?? cageState;
      if (!c) return prev;
      return { ...prev, cage: { ...c, showMesh: !c.showMesh } };
    });
  };

  const handleCloseCage = () => {
    onUpdateSession((prev) => {
      const c = prev.cage ?? cageState;
      if (!c || c.points.length < 3) return prev;
      return { ...prev, cage: { ...c, closed: true, phase: 'deform' } };
    });
  };

  const handleDeleteCagePoint = (ptId: string) => {
    onUpdateSession((prev) => {
      const c = prev.cage ?? cageState;
      if (!c) return prev;
      if (c.closed && c.points.length <= 3) return prev;
      const nextPts = c.points.filter((pt) => pt.id !== ptId);
      return {
        ...prev,
        cage: {
          ...c,
          points: nextPts,
          selectedPointId: c.selectedPointId === ptId ? null : c.selectedPointId,
        },
      };
    });
  };

  const handleCageSurfacePointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0 || isSpaceDown || !cageState) return;
    if (cageState.closed) return; // When closed, vertex/edge handles drive interaction
    e.stopPropagation();
    e.preventDefault();

    const docPt = clientToCanvas(e.clientX, e.clientY);

    // Clicking near first point closes custom cage once >= 3 points exist
    if (cageState.points.length >= 3) {
      const first = cageState.points[0];
      const closeDist = 14 / Math.max(0.1, zoom);
      if (Math.hypot(docPt.x - first.x, docPt.y - first.y) <= closeDist) {
        handleCloseCage();
        return;
      }
    }

    const newPt: CagePoint = {
      id: `cage-${Date.now()}-${cageIdCounterRef.current++}`,
      restX: docPt.x,
      restY: docPt.y,
      x: docPt.x,
      y: docPt.y,
    };
    onUpdateSession((prev) => {
      const c = prev.cage ?? cageState;
      return {
        ...prev,
        cage: {
          ...c,
          points: [...c.points, newPt],
          selectedPointId: newPt.id,
        },
      };
    });
  };

  const startDragCageVertex = (pt: CagePoint, index: number, e: React.PointerEvent) => {
    if (e.button !== 0 || isSpaceDown || !cageState) return;
    e.stopPropagation();
    e.preventDefault();

    // Closing an open custom cage by clicking vertex 0
    if (!cageState.closed && index === 0 && cageState.points.length >= 3) {
      handleCloseCage();
      return;
    }

    if (activeDragCleanupRef.current) activeDragCleanupRef.current();

    const isEditPhase = cageState.phase === 'edit';
    const startClientX = e.clientX;
    const startClientY = e.clientY;
    const initX = pt.x;
    const initY = pt.y;
    const initRestX = pt.restX;
    const initRestY = pt.restY;
    const ptId = pt.id;

    onUpdateSession((prev) => {
      const c = prev.cage ?? cageState;
      return { ...prev, cage: { ...c, selectedPointId: ptId } };
    });

    const handlePointerMove = (ev: PointerEvent) => {
      const { dx, dy } = screenDeltaToCanvas(ev.clientX - startClientX, ev.clientY - startClientY);
      onUpdateSession((prev) => {
        const c = prev.cage ?? cageState;
        return {
          ...prev,
          cage: {
            ...c,
            selectedPointId: ptId,
            points: c.points.map((item) => {
              if (item.id !== ptId) return item;
              if (isEditPhase) {
                return {
                  ...item,
                  restX: initRestX + dx,
                  restY: initRestY + dy,
                  x: initX + dx,
                  y: initY + dy,
                };
              }
              return { ...item, x: initX + dx, y: initY + dy };
            }),
          },
        };
      });
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  const handleCageEdgePointerDown = (edgeIndex: number, e: React.PointerEvent) => {
    if (e.button !== 0 || isSpaceDown || !cageState || !cageState.closed) return;
    e.stopPropagation();
    e.preventDefault();

    const n = cageState.points.length;
    if (n < 3) return;
    const i0 = edgeIndex;
    const i1 = (edgeIndex + 1) % n;

    // In Edit Cage phase: clicking an edge inserts a new control vertex along that edge
    if (cageState.phase === 'edit') {
      const docPt = clientToCanvas(e.clientX, e.clientY);
      const a = cageState.points[i0];
      const b = cageState.points[i1];
      const dx = b.x - a.x;
      const dy = b.y - a.y;
      const lenSq = dx * dx + dy * dy;
      const t = lenSq > 1e-6 ? Math.max(0.05, Math.min(0.95, ((docPt.x - a.x) * dx + (docPt.y - a.y) * dy) / lenSq)) : 0.5;
      const inserted: CagePoint = {
        id: `cage-${Date.now()}-${cageIdCounterRef.current++}`,
        restX: a.restX + t * (b.restX - a.restX),
        restY: a.restY + t * (b.restY - a.restY),
        x: a.x + t * dx,
        y: a.y + t * dy,
      };
      onUpdateSession((prev) => {
        const c = prev.cage ?? cageState;
        const nextPts = [...c.points];
        nextPts.splice(i0 + 1, 0, inserted);
        return { ...prev, cage: { ...c, points: nextPts, selectedPointId: inserted.id } };
      });
      return;
    }

    // In Deform phase: dragging a cage edge translates both endpoints smoothly together
    if (activeDragCleanupRef.current) activeDragCleanupRef.current();
    const startClientX = e.clientX;
    const startClientY = e.clientY;
    const p0 = { ...cageState.points[i0] };
    const p1 = { ...cageState.points[i1] };

    const handlePointerMove = (ev: PointerEvent) => {
      const { dx, dy } = screenDeltaToCanvas(ev.clientX - startClientX, ev.clientY - startClientY);
      onUpdateSession((prev) => {
        const c = prev.cage ?? cageState;
        return {
          ...prev,
          cage: {
            ...c,
            points: c.points.map((item) => {
              if (item.id === p0.id) return { ...item, x: p0.x + dx, y: p0.y + dy };
              if (item.id === p1.id) return { ...item, x: p1.x + dx, y: p1.y + dy };
              return item;
            }),
          },
        };
      });
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  // Start dragging a perspective corner pin
  const startDragPerspectiveCorner = (index: number, e: React.PointerEvent) => {
    e.stopPropagation();
    e.preventDefault();

    if (activeDragCleanupRef.current) activeDragCleanupRef.current();

    const startX = e.clientX;
    const startY = e.clientY;
    const initialPoint = { ...quad[index] };

    const handlePointerMove = (ev: PointerEvent) => {
      const { dx, dy } = screenDeltaToCanvas(ev.clientX - startX, ev.clientY - startY);
      onUpdateSession((prev) => {
        const currentQuad = prev.perspectiveQuad ? [...prev.perspectiveQuad] : [...quad];
        currentQuad[index] = {
          x: Math.round(initialPoint.x + dx),
          y: Math.round(initialPoint.y + dy),
        };
        return {
          ...prev,
          perspectiveQuad: currentQuad as [Point2D, Point2D, Point2D, Point2D],
        };
      });
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  // Start dragging a mesh control point
  const startDragMeshPoint = (row: number, col: number, e: React.PointerEvent) => {
    e.stopPropagation();
    e.preventDefault();

    if (activeDragCleanupRef.current) activeDragCleanupRef.current();

    const startX = e.clientX;
    const startY = e.clientY;
    const initialPoint = { ...meshPoints[row][col] };

    const handlePointerMove = (ev: PointerEvent) => {
      const { dx, dy } = screenDeltaToCanvas(ev.clientX - startX, ev.clientY - startY);
      onUpdateSession((prev) => {
        const currentMesh = (prev.meshPoints || meshPoints).map((r) => [...r]);
        currentMesh[row][col] = {
          x: Math.round(initialPoint.x + dx),
          y: Math.round(initialPoint.y + dy),
        };
        return {
          ...prev,
          meshPoints: currentMesh,
        };
      });
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  // Start dragging affine handles (Move, Rotate, Scale)
  const startDragAffine = (
    dragMode: 'move' | 'rotate' | 'scale',
    e: React.PointerEvent,
    handle?: string
  ) => {
    e.stopPropagation();
    e.preventDefault();

    if (activeDragCleanupRef.current) activeDragCleanupRef.current();

    const startX = e.clientX;
    const startY = e.clientY;
    const initX = session.x;
    const initY = session.y;
    const initW = session.width;
    const initH = session.height;
    const initRot = session.rotation;
    const boxRect = dragMode === 'rotate' ? containerRef.current?.getBoundingClientRect() : null;
    const centerScreenX = boxRect ? boxRect.left + boxRect.width / 2 : startX;
    const centerScreenY = boxRect ? boxRect.top + boxRect.height / 2 : startY;
    const startRotVec =
      dragMode === 'rotate'
        ? screenDeltaToCanvas(startX - centerScreenX, startY - centerScreenY)
        : { dx: 0, dy: -1 };
    const startAngleRad = Math.atan2(startRotVec.dy, startRotVec.dx);

    const handlePointerMove = (ev: PointerEvent) => {
      const { dx, dy } = screenDeltaToCanvas(ev.clientX - startX, ev.clientY - startY);

      if (dragMode === 'move') {
        let finalDx = dx;
        let finalDy = dy;
        if (ev.shiftKey) {
          if (Math.abs(finalDx) > Math.abs(finalDy)) finalDy = 0;
          else finalDx = 0;
        }
        onUpdateSession((prev) => ({
          ...prev,
          x: Math.round(initX + finalDx),
          y: Math.round(initY + finalDy),
        }));
      } else if (dragMode === 'rotate') {
        const currVec = screenDeltaToCanvas(
          ev.clientX - centerScreenX,
          ev.clientY - centerScreenY
        );
        const angleRad = Math.atan2(currVec.dy, currVec.dx);
        let angleDeg = initRot + ((angleRad - startAngleRad) * 180) / Math.PI;
        if (ev.shiftKey) {
          angleDeg = Math.round(angleDeg / 15) * 15;
        }
        onUpdateSession((prev) => ({
          ...prev,
          rotation: Math.round(((angleDeg % 360) + 360) % 360),
        }));
      } else if (dragMode === 'scale' && handle) {
        const objRotRad = (-initRot * Math.PI) / 180;
        const oCos = Math.cos(objRotRad);
        const oSin = Math.sin(objRotRad);
        const dxLocal = dx * oCos - dy * oSin;
        const dyLocal = dx * oSin + dy * oCos;

        const isLeft = handle.includes('w');
        const isRight = handle.includes('e');
        const isTop = handle.includes('n');
        const isBottom = handle.includes('s');

        let newW = initW;
        let newH = initH;
        let du = 0;
        let dv = 0;

        if (isRight) {
          newW = Math.max(10, initW + dxLocal);
          du = (newW - initW) / 2;
        } else if (isLeft) {
          newW = Math.max(10, initW - dxLocal);
          du = -(newW - initW) / 2;
        }

        if (isBottom) {
          newH = Math.max(10, initH + dyLocal);
          dv = (newH - initH) / 2;
        } else if (isTop) {
          newH = Math.max(10, initH - dyLocal);
          dv = -(newH - initH) / 2;
        }

        if (ev.shiftKey && (isLeft || isRight) && (isTop || isBottom)) {
          const scale = Math.max(newW / initW, newH / initH);
          newW = Math.max(10, Math.round(initW * scale));
          newH = Math.max(10, Math.round(initH * scale));
          du = isRight ? (newW - initW) / 2 : -(newW - initW) / 2;
          dv = isBottom ? (newH - initH) / 2 : -(newH - initH) / 2;
        }

        const objRotAngle = (initRot * Math.PI) / 180;
        const dCenterX = du * Math.cos(objRotAngle) - dv * Math.sin(objRotAngle);
        const dCenterY = du * Math.sin(objRotAngle) + dv * Math.cos(objRotAngle);

        onUpdateSession((prev) => ({
          ...prev,
          x: Math.round(initX + initW / 2 + dCenterX - newW / 2),
          y: Math.round(initY + initH / 2 + dCenterY - newH / 2),
          width: Math.round(newW),
          height: Math.round(newH),
        }));
      }
    };

    const handlePointerUp = () => {
      window.removeEventListener('pointermove', handlePointerMove);
      window.removeEventListener('pointerup', handlePointerUp);
      activeDragCleanupRef.current = null;
    };

    activeDragCleanupRef.current = handlePointerUp;
    window.addEventListener('pointermove', handlePointerMove);
    window.addEventListener('pointerup', handlePointerUp);
  };

  const handleFlipH = () => {
    onUpdateSession((prev) => flipTransformSession(prev, 'horizontal'));
  };

  const handleFlipV = () => {
    onUpdateSession((prev) => flipTransformSession(prev, 'vertical'));
  };

  const handleReset = () => {
    onUpdateSession((prev) => resetTransformSession(prev));
  };

  // Build SVG path string for Puppet triangulated mesh wireframe
  const puppetWireframePath = useMemo(() => {
    if (mode !== 'puppet' || !puppetMesh || !puppetSolved || session.puppet?.showMesh === false) {
      return '';
    }
    const edges = puppetMesh.edges;
    const xs = puppetSolved.x;
    const ys = puppetSolved.y;
    const parts: string[] = [];
    for (let i = 0; i < edges.length; i += 2) {
      const a = edges[i];
      const b = edges[i + 1];
      parts.push(`M${xs[a].toFixed(1)} ${ys[a].toFixed(1)}L${xs[b].toFixed(1)} ${ys[b].toFixed(1)}`);
    }
    return parts.join('');
  }, [mode, puppetMesh, puppetSolved, session.puppet?.showMesh]);

  // Build SVG path string for optional Cage internal mesh wireframe
  const cageWireframePath = useMemo(() => {
    if (mode !== 'cage' || !cageEval || !cageState?.showMesh) return '';
    const edges = cageEval.edges;
    const xs = cageEval.deformedX;
    const ys = cageEval.deformedY;
    const parts: string[] = [];
    for (let i = 0; i < edges.length; i += 2) {
      const a = edges[i];
      const b = edges[i + 1];
      parts.push(`M${xs[a].toFixed(1)} ${ys[a].toFixed(1)}L${xs[b].toFixed(1)} ${ys[b].toFixed(1)}`);
    }
    return parts.join('');
  }, [mode, cageEval, cageState?.showMesh]);

  const invZoom = zoom > 0 ? 1 / zoom : 1;
  const handleSize = 8;
  const pinSize = 10;

  const puppetPins = session.puppet?.pins ?? [];
  const selectedPin =
    mode === 'puppet' && session.puppet?.selectedPinId
      ? puppetPins.find((p) => p.id === session.puppet?.selectedPinId) ?? null
      : null;

  const currentExpansion = session.puppet?.expansion ?? 6;
  const stepExpansion = (dir: -1 | 1) => {
    let idx = EXPANSION_STEPS.findIndex((v) => v >= currentExpansion);
    if (idx < 0) idx = EXPANSION_STEPS.length - 1;
    const nextIdx = Math.max(0, Math.min(EXPANSION_STEPS.length - 1, idx + dir));
    handleChangePuppetMeshParams(session.puppet?.density ?? 'normal', EXPANSION_STEPS[nextIdx]);
  };

  return (
    <>
      {/* Exact (0, 0) document-space anchor for pan/zoom/rotation/flip-invariant clientToCanvas */}
      <div
        ref={docOriginRef}
        className="absolute left-0 top-0 w-0 h-0 pointer-events-none"
        aria-hidden="true"
      />

      {/* 1. Affine Mode Container */}
      {mode === 'affine' && (
        <div
          ref={containerRef}
          className="absolute select-none pointer-events-auto z-30"
          style={{
            left: `${session.x}px`,
            top: `${session.y}px`,
            width: `${session.width}px`,
            height: `${session.height}px`,
            transform: `rotate(${session.rotation}deg)`,
            transformOrigin: '50% 50%',
          }}
        >
          {/* Preview Canvas */}
          <canvas
            ref={previewCanvasRef}
            className="w-full h-full pointer-events-none block"
            style={{
              transform: `scale(${session.flipH ? -1 : 1}, ${session.flipV ? -1 : 1})`,
              imageRendering: zoom >= 2 ? 'pixelated' : 'auto',
            }}
          />

          {/* Bounding Box Outline (Drag Body to Move) */}
          <div
            onPointerDown={(e) => startDragAffine('move', e)}
            className="absolute inset-0 border-2 border-cyan-400 bg-cyan-400/5 cursor-move"
            title={t('Drag to Move')}
          />

          {/* Rotation Stem & Handle */}
          <div
            className="absolute left-1/2 top-0 flex flex-col items-center pointer-events-auto"
            style={{
              transform: `translateX(-50%) translateY(calc(-100% - ${4 * invZoom}px)) scale(${invZoom})`,
              transformOrigin: 'bottom center',
            }}
            onPointerDown={(e) => startDragAffine('rotate', e)}
            title={t('Drag to Rotate')}
          >
            <div className="w-3.5 h-3.5 rounded-full bg-cyan-400 border border-white shadow-md cursor-grab active:cursor-grabbing hover:scale-125 transition-transform" />
            <div className="w-0.5 h-2.5 bg-cyan-400" />
          </div>

          {/* Center Pivot Point */}
          <div
            className="absolute left-1/2 top-1/2 w-2 h-2 rounded-full border border-cyan-400 bg-white pointer-events-none shadow-xs"
            style={{
              transform: `translate(-50%, -50%) scale(${invZoom})`,
              transformOrigin: 'center',
            }}
          />

          {/* 8 Resize Scale Handles */}
          {(['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'] as const).map((h) => {
            const left = h.includes('w') ? '0%' : h.includes('e') ? '100%' : '50%';
            const top = h.includes('n') ? '0%' : h.includes('s') ? '100%' : '50%';
            const cursor =
              h === 'nw' || h === 'se'
                ? 'nwse-resize'
                : h === 'ne' || h === 'sw'
                ? 'nesw-resize'
                : h === 'n' || h === 's'
                ? 'ns-resize'
                : 'ew-resize';

            return (
              <div
                key={h}
                onPointerDown={(e) => startDragAffine('scale', e, h)}
                className={`absolute bg-white border border-cyan-500 shadow-sm cursor-${cursor} hover:scale-125 pointer-events-auto`}
                style={{
                  left,
                  top,
                  width: `${handleSize}px`,
                  height: `${handleSize}px`,
                  transform: `translate(-50%, -50%) scale(${invZoom})`,
                  transformOrigin: 'center',
                }}
              />
            );
          })}
        </div>
      )}

      {/* 2. Non-Affine Warp Preview Canvas & Handles (Perspective / Mesh / Puppet / Cage) */}
      {mode !== 'affine' && (
        <>
          {/* Deformed Preview Canvas */}
          <div
            className="absolute pointer-events-none z-30"
            style={{
              left: `${nonAffineBounds.minX}px`,
              top: `${nonAffineBounds.minY}px`,
              width: `${nonAffineBounds.width}px`,
              height: `${nonAffineBounds.height}px`,
            }}
          >
            <canvas
              ref={previewCanvasRef}
              className="w-full h-full block"
              style={{ imageRendering: zoom >= 2 ? 'pixelated' : 'auto' }}
            />
          </div>

          {/* Interactive Click Surface for Puppet Pin Placement or Custom Cage Drawing */}
          {(mode === 'puppet' || (mode === 'cage' && cageState && !cageState.closed)) &&
            !isSpaceDown && (
              <div
                data-testid={
                  mode === 'puppet' ? 'puppet-warp-surface' : 'cage-draw-surface'
                }
                onPointerDown={
                  mode === 'puppet'
                    ? handlePuppetSurfacePointerDown
                    : handleCageSurfacePointerDown
                }
                onPointerMove={
                  mode === 'cage' && cageState && !cageState.closed
                    ? (e) => setHoverDocPt(clientToCanvas(e.clientX, e.clientY))
                    : undefined
                }
                onPointerLeave={
                  mode === 'cage' ? () => setHoverDocPt(null) : undefined
                }
                className="absolute inset-0 z-31 cursor-crosshair pointer-events-auto"
              />
            )}

          {/* SVG Overlay for Quad, Mesh Lattice, Puppet Wireframe, or Cage Polygon */}
          <svg
            className="absolute inset-0 pointer-events-none z-32 overflow-visible"
            style={{ width: '100%', height: '100%' }}
          >
            {mode === 'perspective' && (
              <polygon
                points={`${quad[0].x},${quad[0].y} ${quad[1].x},${quad[1].y} ${quad[2].x},${quad[2].y} ${quad[3].x},${quad[3].y}`}
                fill="none"
                stroke="#22d3ee"
                strokeWidth={1.5 * invZoom}
                strokeDasharray={`${4 * invZoom} ${4 * invZoom}`}
              />
            )}

            {mode === 'mesh' && (
              <>
                {meshPoints.map((row, r) => (
                  <polyline
                    key={`h-${r}`}
                    points={row.map((p) => `${p.x},${p.y}`).join(' ')}
                    fill="none"
                    stroke="#22d3ee"
                    strokeWidth={1.2 * invZoom}
                    strokeDasharray={`${3 * invZoom} ${3 * invZoom}`}
                  />
                ))}
                {meshPoints[0]?.map((_, c) => (
                  <polyline
                    key={`v-${c}`}
                    points={meshPoints.map((row) => `${row[c].x},${row[c].y}`).join(' ')}
                    fill="none"
                    stroke="#22d3ee"
                    strokeWidth={1.2 * invZoom}
                    strokeDasharray={`${3 * invZoom} ${3 * invZoom}`}
                  />
                ))}
              </>
            )}

            {mode === 'puppet' && puppetWireframePath && (
              <path
                d={puppetWireframePath}
                fill="none"
                stroke="#38bdf8"
                strokeOpacity={0.34}
                strokeWidth={0.9 * invZoom}
                strokeLinejoin="round"
              />
            )}

            {mode === 'cage' && cageWireframePath && (
              <path
                d={cageWireframePath}
                fill="none"
                stroke="#38bdf8"
                strokeOpacity={0.28}
                strokeWidth={0.9 * invZoom}
              />
            )}

            {mode === 'cage' && cageState && cageState.points.length > 0 && (
              <>
                {cageState.closed ? (
                  <>
                    <polygon
                      points={cageState.points.map((p) => `${p.x},${p.y}`).join(' ')}
                      fill={
                        cageState.phase === 'edit'
                          ? 'rgba(251, 191, 36, 0.05)'
                          : 'rgba(34, 211, 238, 0.03)'
                      }
                      stroke={cageState.phase === 'edit' ? '#fbbf24' : '#22d3ee'}
                      strokeWidth={1.7 * invZoom}
                      strokeDasharray={
                        cageState.phase === 'edit'
                          ? `${5 * invZoom} ${3 * invZoom}`
                          : undefined
                      }
                    />
                    {/* Interactive Cage Edges (Insert vertex in Edit mode, Drag edge in Deform mode) */}
                    {!isSpaceDown &&
                      cageState.points.map((pt, i) => {
                        const next = cageState.points[(i + 1) % cageState.points.length];
                        return (
                          <line
                            key={`cage-edge-${pt.id}`}
                            x1={pt.x}
                            y1={pt.y}
                            x2={next.x}
                            y2={next.y}
                            stroke="transparent"
                            strokeWidth={12 * invZoom}
                            style={{
                              pointerEvents: 'stroke',
                              cursor: cageState.phase === 'edit' ? 'copy' : 'move',
                            }}
                            onPointerDown={(e) => handleCageEdgePointerDown(i, e)}
                          />
                        );
                      })}
                  </>
                ) : (
                  <>
                    <polyline
                      points={cageState.points.map((p) => `${p.x},${p.y}`).join(' ')}
                      fill="none"
                      stroke="#fbbf24"
                      strokeWidth={1.7 * invZoom}
                    />
                    {hoverDocPt && (
                      <line
                        x1={cageState.points[cageState.points.length - 1].x}
                        y1={cageState.points[cageState.points.length - 1].y}
                        x2={hoverDocPt.x}
                        y2={hoverDocPt.y}
                        stroke="#fbbf24"
                        strokeOpacity={0.75}
                        strokeWidth={1.3 * invZoom}
                        strokeDasharray={`${4 * invZoom} ${3 * invZoom}`}
                      />
                    )}
                  </>
                )}
              </>
            )}
          </svg>

          {/* Perspective Corner Pin Control Handles */}
          {mode === 'perspective' &&
            quad.map((pt, idx) => (
              <div
                key={idx}
                onPointerDown={(e) => startDragPerspectiveCorner(idx, e)}
                className="absolute z-33 bg-white border-2 border-cyan-500 rounded-full shadow-md cursor-grab active:cursor-grabbing hover:scale-125 transition-transform pointer-events-auto"
                style={{
                  left: `${pt.x}px`,
                  top: `${pt.y}px`,
                  width: `${pinSize}px`,
                  height: `${pinSize}px`,
                  transform: `translate(-50%, -50%) scale(${invZoom})`,
                  transformOrigin: 'center',
                }}
                title={t('Corner Pin {index}', { index: idx + 1 })}
              />
            ))}

          {/* Mesh Warp Control Handles */}
          {mode === 'mesh' &&
            meshPoints.map((row, r) =>
              row.map((pt, c) => (
                <div
                  key={`${r}-${c}`}
                  onPointerDown={(e) => startDragMeshPoint(r, c, e)}
                  className={`absolute z-33 rounded-full border shadow-sm cursor-grab active:cursor-grabbing hover:scale-125 pointer-events-auto ${
                    r === 0 || r === meshPoints.length - 1 || c === 0 || c === row.length - 1
                      ? 'bg-cyan-400 border-white'
                      : 'bg-white border-cyan-500'
                  }`}
                  style={{
                    left: `${pt.x}px`,
                    top: `${pt.y}px`,
                    width: `${handleSize}px`,
                    height: `${handleSize}px`,
                    transform: `translate(-50%, -50%) scale(${invZoom})`,
                    transformOrigin: 'center',
                  }}
                  title={t('Mesh Handle [{row}, {col}]', { row: r, col: c })}
                />
              ))
            )}

          {/* Puppet Warp Joint Pins & Selected Pin Rotation Ring */}
          {mode === 'puppet' &&
            puppetPins.map((pin, idx) => {
              const isSelected = session.puppet?.selectedPinId === pin.id;
              const rotRad = (pin.rotation * Math.PI) / 180;
              const ringRadiusPx = 22;
              const knobX = Math.cos(rotRad) * ringRadiusPx;
              const knobY = Math.sin(rotRad) * ringRadiusPx;

              return (
                <div
                  key={pin.id}
                  data-testid={`puppet-pin-${idx}`}
                  className="absolute z-34 pointer-events-none"
                  style={{
                    left: `${pin.x}px`,
                    top: `${pin.y}px`,
                    transform: `scale(${invZoom})`,
                    transformOrigin: '0 0',
                  }}
                >
                  {/* Rotation Ring & Handle around Selected Pin */}
                  {isSelected && (
                    <>
                      <div
                        className="absolute rounded-full border border-dashed border-amber-300/80 pointer-events-none"
                        style={{
                          left: `${-ringRadiusPx}px`,
                          top: `${-ringRadiusPx}px`,
                          width: `${ringRadiusPx * 2}px`,
                          height: `${ringRadiusPx * 2}px`,
                        }}
                      />
                      <div
                        data-testid={`puppet-pin-rotate-${idx}`}
                        onPointerDown={(e) => startRotatePuppetPin(pin, e)}
                        onDoubleClick={(e) => {
                          e.stopPropagation();
                          handleResetPinRotation(pin.id);
                        }}
                        title={t(
                          'Drag to rotate joint ({angle}°, Shift snaps 15°, double-click resets)',
                          { angle: Math.round(pin.rotation) }
                        )}
                        className="absolute w-2.5 h-2.5 rounded-full bg-amber-400 border border-black shadow-md cursor-alias hover:scale-125 transition-transform pointer-events-auto"
                        style={{
                          left: `${knobX}px`,
                          top: `${knobY}px`,
                          transform: 'translate(-50%, -50%)',
                        }}
                      />
                      {Math.abs(pin.rotation) >= 0.5 && (
                        <div
                          className="absolute px-1 py-0.5 rounded-ui-xs bg-ui-floating border border-ui-warning/50 text-ui-warning shadow-ui-floating font-ui-mono tabular-nums text-[9px] whitespace-nowrap pointer-events-none"
                          style={{
                            left: '0px',
                            top: `${-ringRadiusPx - 14}px`,
                            transform: `translateX(-50%) scale(${flipX ? -1 : 1}, ${flipY ? -1 : 1})`,
                          }}
                        >
                          {pin.rotation > 0 ? `+${Math.round(pin.rotation)}°` : `${Math.round(pin.rotation)}°`}
                        </div>
                      )}
                    </>
                  )}

                  {/* Interactive Pin Core Handle */}
                  <div
                    onPointerDown={(e) => startDragPuppetPin(pin, e)}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      e.stopPropagation();
                      handleDeletePuppetPin(pin.id);
                    }}
                    title={t(
                      'Pin #{index} · Drag to move · Alt+Drag or ring to rotate · Right-click or Del to remove',
                      { index: idx + 1 }
                    )}
                    className={`absolute rounded-full shadow-md cursor-grab active:cursor-grabbing hover:scale-125 transition-transform pointer-events-auto flex items-center justify-center ${
                      isSelected
                        ? 'w-3.5 h-3.5 bg-amber-400 border-2 border-white ring-2 ring-amber-400/40'
                        : 'w-3 h-3 bg-cyan-400 border-2 border-black ring-1 ring-white/80'
                    }`}
                    style={{
                      left: '0px',
                      top: '0px',
                      transform: 'translate(-50%, -50%)',
                    }}
                  >
                    <div className="w-1 h-1 rounded-full bg-black" />
                  </div>
                </div>
              );
            })}

          {/* Cage Transform Vertex Handles */}
          {mode === 'cage' &&
            cageState &&
            cageState.points.map((pt, idx) => {
              const isSelected = cageState.selectedPointId === pt.id;
              const isCloseTarget = !cageState.closed && idx === 0 && cageState.points.length >= 3;
              return (
                <div
                  key={pt.id}
                  data-testid={`cage-vertex-${idx}`}
                  onPointerDown={(e) => startDragCageVertex(pt, idx, e)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    handleDeleteCagePoint(pt.id);
                  }}
                  title={
                    isCloseTarget
                      ? t('Click to close cage & begin deforming')
                      : cageState.phase === 'edit'
                        ? t('Cage Vertex {index} · Drag to shape cage · Right-click to remove', {
                            index: idx + 1,
                          })
                        : t('Cage Vertex {index} · Drag to warp', { index: idx + 1 })
                  }
                  className={`absolute z-34 rounded-full border-2 shadow-md cursor-grab active:cursor-grabbing hover:scale-125 transition-transform pointer-events-auto ${
                    isCloseTarget
                      ? 'bg-emerald-400 border-white ring-2 ring-emerald-400/50'
                      : cageState.phase === 'edit'
                        ? isSelected
                          ? 'bg-amber-300 border-white'
                          : 'bg-amber-400 border-black'
                        : isSelected
                          ? 'bg-cyan-300 border-white ring-2 ring-cyan-400/40'
                          : 'bg-white border-cyan-500'
                  }`}
                  style={{
                    left: `${pt.x}px`,
                    top: `${pt.y}px`,
                    width: `${isCloseTarget ? 12 : 10}px`,
                    height: `${isCloseTarget ? 12 : 10}px`,
                    transform: `translate(-50%, -50%) scale(${invZoom})`,
                    transformOrigin: 'center',
                  }}
                />
              );
            })}
        </>
      )}

      {/* 3. Floating Transform Toolbar (Pinned below transform boundary) */}
      <div
        data-testid="transform-toolbar"
        className="absolute z-40 pointer-events-auto bg-ui-floating border border-ui-default rounded-ui-md shadow-ui-floating px-1.5 py-1 flex flex-col items-center gap-1 whitespace-nowrap select-none text-xs text-ui-primary"
        style={{
          left: `${nonAffineBounds.minX + nonAffineBounds.width / 2}px`,
          top: `${nonAffineBounds.maxY}px`,
          transform: `translateX(-50%) translateY(${16 * invZoom}px) scale(${(flipX ? -1 : 1) * invZoom}, ${(flipY ? -1 : 1) * invZoom})`,
          transformOrigin: 'top center',
        }}
        onPointerDown={(e) => e.stopPropagation()}
      >
        {/* Row 1: Mode Switchers + Apply / Cancel + Flip / Reset */}
        <div className="flex items-center space-x-1.5">
          <div className="flex items-center space-x-0.5 bg-ui-input p-0.5 rounded-ui-sm border border-ui-subtle">
            <button
              type="button"
              onClick={() => handleSwitchMode('affine')}
              title={t('Free Transform (Affine Scale & Rotate)')}
              className={`px-2 py-0.5 rounded-ui-xs text-[11px] font-medium cursor-pointer transition-colors ${
                mode === 'affine'
                  ? 'bg-ui-accent text-ui-accent-contrast'
                  : 'text-ui-muted hover:text-ui-primary'
              }`}
            >
              {tc('transformMode', 'Free')}
            </button>

            <button
              type="button"
              onClick={() => handleSwitchMode('perspective')}
              title={t('Perspective Quad (4-Point Homography)')}
              className={`px-2 py-0.5 rounded-ui-xs text-[11px] font-medium cursor-pointer transition-colors ${
                mode === 'perspective'
                  ? 'bg-ui-accent text-ui-accent-contrast'
                  : 'text-ui-muted hover:text-ui-primary'
              }`}
            >
              {t('Perspective')}
            </button>

            <button
              type="button"
              onClick={() => handleSwitchMode('mesh')}
              title={t('Mesh Warp (Catmull-Rom Bicubic Lattice)')}
              className={`px-2 py-0.5 rounded-ui-xs text-[11px] font-medium cursor-pointer transition-colors ${
                mode === 'mesh'
                  ? 'bg-ui-accent text-ui-accent-contrast'
                  : 'text-ui-muted hover:text-ui-primary'
              }`}
            >
              {t('Mesh')}
            </button>

            <button
              type="button"
              data-testid="transform-mode-puppet"
              onClick={() => handleSwitchMode('puppet')}
              title={t('Puppet Warp (Place joint pins to bend limbs, tilt head & adjust cloak folds)')}
              className={`px-2 py-0.5 rounded-ui-xs text-[11px] font-medium cursor-pointer transition-colors ${
                mode === 'puppet'
                  ? 'bg-ui-accent text-ui-accent-contrast'
                  : 'text-ui-muted hover:text-ui-primary'
              }`}
            >
              {t('Puppet')}
            </button>

            <button
              type="button"
              data-testid="transform-mode-cage"
              onClick={() => handleSwitchMode('cage')}
              title={t('Cage Transform (Deform artwork inside an editable polygon cage)')}
              className={`px-2 py-0.5 rounded-ui-xs text-[11px] font-medium cursor-pointer transition-colors ${
                mode === 'cage'
                  ? 'bg-ui-accent text-ui-accent-contrast'
                  : 'text-ui-muted hover:text-ui-primary'
              }`}
            >
              {t('Cage')}
            </button>
          </div>

          <div className="w-px h-4 bg-ui-subtle" />

          {/* Apply */}
          <button
            type="button"
            onClick={onApply}
            title={t('Apply Transform (Enter)')}
            className="px-2.5 py-1 bg-ui-accent text-ui-accent-contrast hover:opacity-90 rounded-ui-sm text-[11px] font-medium cursor-pointer transition-opacity"
          >
            {t('Apply')}
          </button>

          {/* Cancel */}
          <button
            type="button"
            onClick={onCancel}
            title={t('Cancel Transform (Esc)')}
            className="px-2 py-1 bg-ui-control hover:bg-ui-control-hover text-ui-primary rounded-ui-sm text-[11px] cursor-pointer transition-colors"
          >
            {t('Cancel')}
          </button>

          <div className="w-px h-4 bg-ui-subtle" />

          {/* Flip Horizontal */}
          <button
            type="button"
            onClick={handleFlipH}
            title={t('Flip Horizontal')}
            className={`p-1 rounded-ui-xs transition-colors cursor-pointer ${
              session.flipH
                ? 'bg-ui-accent-subtle text-ui-accent'
                : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            <FlipHorizontal className="w-3.5 h-3.5" />
          </button>

          {/* Flip Vertical */}
          <button
            type="button"
            onClick={handleFlipV}
            title={t('Flip Vertical')}
            className={`p-1 rounded-ui-xs transition-colors cursor-pointer ${
              session.flipV
                ? 'bg-ui-accent-subtle text-ui-accent'
                : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
            }`}
          >
            <FlipVertical className="w-3.5 h-3.5" />
          </button>

          {/* Reset */}
          <button
            type="button"
            onClick={handleReset}
            title={t('Reset Transform')}
            className="p-1 text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover rounded-ui-xs transition-colors cursor-pointer"
          >
            <RotateCcw className="w-3.5 h-3.5" />
          </button>
        </div>

        {/* Row 2: Mesh Grid Density */}
        {mode === 'mesh' && (
          <div className="flex items-center space-x-1 pt-0.5 border-t border-ui-subtle w-full justify-center text-[11px] text-ui-muted">
            <span>{t('Grid')}</span>
            {[3, 4, 5, 6, 8].map((size) => (
              <button
                type="button"
                key={size}
                onClick={() => handleChangeMeshGrid(size)}
                className={`px-1.5 py-0.5 rounded-ui-xs font-ui-mono tabular-nums cursor-pointer transition-colors ${
                  (session.meshCols || 4) === size
                    ? 'bg-ui-accent-subtle text-ui-accent font-medium'
                    : 'hover:text-ui-primary hover:bg-ui-control-hover'
                }`}
              >
                {size}x{size}
              </button>
            ))}
          </div>
        )}

        {/* Row 2: Puppet Warp Controls */}
        {mode === 'puppet' && (
          <div className="flex items-center space-x-1.5 pt-0.5 border-t border-ui-subtle w-full justify-center text-[10px] text-ui-muted">
            {/* Rigidity */}
            <div className="flex items-center space-x-0.5 bg-ui-input p-0.5 rounded-ui-sm border border-ui-subtle">
              {(['rigid', 'normal', 'distort'] as const).map((rMode) => (
                <button
                  type="button"
                  key={rMode}
                  onClick={() => handleChangePuppetRigidity(rMode)}
                  title={
                    rMode === 'rigid'
                      ? t('Rigid (Preserves bone/limb rigidity & volume)')
                      : rMode === 'normal'
                        ? t('Normal (Balanced ARAP smooth bending)')
                        : t('Distort (Elastic similarity stretch for cloaks & stylization)')
                  }
                  className={`px-1.5 py-0.5 rounded-ui-xs capitalize cursor-pointer transition-colors ${
                    (session.puppet?.rigidity ?? 'normal') === rMode
                      ? 'bg-ui-control-active text-ui-primary font-medium'
                      : 'text-ui-muted hover:text-ui-primary'
                  }`}
                >
                  {tc('puppetRigidity', rMode)}
                </button>
              ))}
            </div>

            {/* Density */}
            <div className="flex items-center space-x-0.5 bg-ui-input p-0.5 rounded-ui-sm border border-ui-subtle">
              {(['coarse', 'normal', 'fine'] as const).map((dMode) => (
                <button
                  type="button"
                  key={dMode}
                  onClick={() => handleChangePuppetMeshParams(dMode, currentExpansion)}
                  title={t('Mesh Density: {density}', {
                    density: tc('meshDensity', dMode),
                  })}
                  className={`px-1.5 py-0.5 rounded-ui-xs capitalize cursor-pointer transition-colors ${
                    (session.puppet?.density ?? 'normal') === dMode
                      ? 'bg-ui-control-active text-ui-primary font-medium'
                      : 'text-ui-muted hover:text-ui-primary'
                  }`}
                >
                  {dMode === 'coarse' ? t('Low') : dMode === 'normal' ? t('Med') : t('Fine')}
                </button>
              ))}
            </div>

            {/* Expansion */}
            <div
              className="flex items-center space-x-0.5 bg-ui-input px-1 py-0.5 rounded-ui-sm border border-ui-subtle"
              title={t('Mesh Expansion padding around silhouette')}
            >
              <span className="text-ui-muted">{t('Exp')}</span>
              <button
                type="button"
                onClick={() => stepExpansion(-1)}
                className="px-1 text-ui-muted hover:text-ui-primary cursor-pointer"
                title={t('Decrease mesh expansion')}
              >
                -
              </button>
              <span className="font-ui-mono tabular-nums text-ui-primary min-w-[24px] text-center">
                {currentExpansion}px
              </span>
              <button
                type="button"
                onClick={() => stepExpansion(1)}
                className="px-1 text-ui-muted hover:text-ui-primary cursor-pointer"
                title={t('Increase mesh expansion')}
              >
                +
              </button>
            </div>

            {/* Toggle Mesh Wireframe */}
            <button
              type="button"
              onClick={handleTogglePuppetShowMesh}
              title={t('Show / Hide Mesh Wireframe')}
              className={`px-1.5 py-0.5 rounded-ui-xs flex items-center gap-1 cursor-pointer transition-colors ${
                session.puppet?.showMesh !== false
                  ? 'bg-ui-accent-subtle text-ui-accent'
                  : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
              }`}
            >
              <Grid className="w-3 h-3" />
              <span>{t('Mesh')}</span>
            </button>

            {/* Selected Pin Depth & Delete Controls */}
            {selectedPin && (
              <>
                <div className="w-px h-3.5 bg-ui-subtle" />
                <div className="flex items-center space-x-0.5">
                  <button
                    type="button"
                    onClick={() => handleAdjustPinDepth(selectedPin.id, -1)}
                    title={t('Send Pin Depth Backward (limb behind)')}
                    className="p-0.5 rounded-ui-xs hover:bg-ui-control-hover hover:text-ui-primary cursor-pointer"
                  >
                    <ArrowDown className="w-3 h-3" />
                  </button>
                  <button
                    type="button"
                    onClick={() => handleAdjustPinDepth(selectedPin.id, 1)}
                    title={t('Bring Pin Depth Forward (limb in front)')}
                    className="p-0.5 rounded-ui-xs hover:bg-ui-control-hover hover:text-ui-primary cursor-pointer"
                  >
                    <ArrowUp className="w-3 h-3" />
                  </button>
                  {selectedPin.depth !== 0 && (
                    <span className="font-ui-mono tabular-nums text-[9px] text-ui-accent px-0.5">
                      Z{selectedPin.depth > 0 ? `+${selectedPin.depth}` : selectedPin.depth}
                    </span>
                  )}
                  <button
                    type="button"
                    onClick={() => handleResetPinRotation(selectedPin.id)}
                    title={t('Reset selected pin rotation to 0°')}
                    className="px-1 py-0.5 rounded-ui-xs font-ui-mono tabular-nums text-[10px] hover:bg-ui-control-hover text-ui-warning cursor-pointer"
                  >
                    {Math.round(selectedPin.rotation)}°
                  </button>
                  <button
                    type="button"
                    onClick={() => handleDeletePuppetPin(selectedPin.id)}
                    title={t('Remove Selected Pin (Del)')}
                    className="p-0.5 rounded-ui-xs text-ui-muted hover:text-ui-danger hover:bg-ui-control-hover cursor-pointer"
                  >
                    <Trash2 className="w-3 h-3" />
                  </button>
                </div>
              </>
            )}

            <div className="w-px h-3.5 bg-ui-subtle" />

            {puppetPins.length === 0 ? (
              <span className="text-ui-secondary px-1">{t('Click artwork to place joint pins')}</span>
            ) : (
              <div className="flex items-center space-x-1">
                <span className="font-ui-mono tabular-nums text-ui-secondary">
                  {puppetPins.length === 1
                    ? t('{count} pin', { count: puppetPins.length })
                    : t('{count} pins', { count: puppetPins.length })}
                </span>
                <button
                  type="button"
                  onClick={handleClearPuppetPins}
                  title={t('Clear All Pins')}
                  className="px-1.5 py-0.5 rounded-ui-xs hover:bg-ui-control-hover hover:text-ui-danger cursor-pointer transition-colors"
                >
                  {tc('action', 'Clear')}
                </button>
              </div>
            )}
          </div>
        )}

        {/* Row 2: Cage Transform Controls */}
        {mode === 'cage' && cageState && (
          <div className="flex items-center space-x-1.5 pt-0.5 border-t border-ui-subtle w-full justify-center text-[10px] text-ui-muted">
            <div className="flex items-center space-x-0.5 bg-ui-input p-0.5 rounded-ui-sm border border-ui-subtle">
              <button
                type="button"
                disabled={!cageState.closed && cageState.points.length < 3}
                onClick={() => handleSetCagePhase('deform')}
                title={t('Deform Mode: Drag cage vertices or edges to smoothly warp pixels')}
                className={`px-1.5 py-0.5 rounded-ui-xs flex items-center gap-1 cursor-pointer transition-colors disabled:opacity-40 ${
                  cageState.phase === 'deform'
                    ? 'bg-ui-control-active text-ui-primary font-medium'
                    : 'text-ui-muted hover:text-ui-primary'
                }`}
              >
                <Move className="w-3 h-3" />
                <span>{t('Deform')}</span>
              </button>
              <button
                type="button"
                onClick={() => handleSetCagePhase('edit')}
                title={t('Edit Cage: Reshape rest cage, click edges to add points, right-click points to delete')}
                className={`px-1.5 py-0.5 rounded-ui-xs flex items-center gap-1 cursor-pointer transition-colors ${
                  cageState.phase === 'edit'
                    ? 'bg-ui-warning/15 text-ui-warning font-medium'
                    : 'text-ui-muted hover:text-ui-primary'
                }`}
              >
                <PenTool className="w-3 h-3" />
                <span>{t('Edit Cage')}</span>
              </button>
            </div>

            {!cageState.closed && (
              <button
                type="button"
                disabled={cageState.points.length < 3}
                onClick={handleCloseCage}
                title={t('Close Cage Polygon')}
                className="px-1.5 py-0.5 rounded-ui-xs bg-ui-success/15 text-ui-success hover:bg-ui-success/25 disabled:opacity-40 flex items-center gap-1 cursor-pointer tabular-nums"
              >
                <Check className="w-3 h-3" />
                <span>{t('Close ({count})', { count: cageState.points.length })}</span>
              </button>
            )}

            <button
              type="button"
              onClick={handleStartRedrawCage}
              title={t('Draw a custom polygon cage around a specific region (head, arm, cloak)')}
              className="px-1.5 py-0.5 rounded-ui-xs hover:bg-ui-control-hover hover:text-ui-primary cursor-pointer transition-colors"
            >
              {t('Redraw')}
            </button>

            <button
              type="button"
              onClick={handleAutoFitCage}
              title={t('Auto-fit tight silhouette cage around artwork')}
              className="px-1.5 py-0.5 rounded-ui-xs hover:bg-ui-control-hover hover:text-ui-primary flex items-center gap-1 cursor-pointer transition-colors"
            >
              <Sparkles className="w-3 h-3" />
              <span>{t('Auto Fit')}</span>
            </button>

            <button
              type="button"
              onClick={handleToggleCageMesh}
              title={t('Show / Hide Internal Cage Mesh')}
              className={`px-1.5 py-0.5 rounded-ui-xs flex items-center gap-1 cursor-pointer transition-colors ${
                cageState.showMesh
                  ? 'bg-ui-accent-subtle text-ui-accent'
                  : 'text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover'
              }`}
            >
              <Grid className="w-3 h-3" />
              <span>{t('Mesh')}</span>
            </button>

            {!cageState.closed && (
              <span className="text-ui-warning px-1">
                {cageState.points.length < 3
                  ? t('Click to place cage vertices')
                  : t('Click first vertex or Close to deform')}
              </span>
            )}
          </div>
        )}
      </div>
    </>
  );
};
