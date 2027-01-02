import { describe, expect, it } from 'vitest';
import { getChangeInside, getFrameInside, getMotionFrame, dragInside, dragMotion } from '../../components/LayerMotionOverlay';
import { applyMotionPose, createLayerMotion, getMotionPose, setMotionKey } from '../layerMotion';
import { bendMotions, type BentMotions } from '../motionBend';

/** Shoulder at 0,0, elbow at 100,0 and a hand at 100,80 */
const arm: BentMotions = {
  parent: createLayerMotion('upper', 0, { x: 0, y: 0 }),
  child: createLayerMotion('fore', 0, { x: 100, y: 0 }),
};
const hand = { x: 100, y: 80 };
const show = ({ parent, child }: BentMotions, point: { x: number; y: number }) =>
  applyMotionPose(parent, getMotionPose(parent, 0), applyMotionPose(child, getMotionPose(child, 0), point));
const expectAt = (point: { x: number; y: number }, x: number, y: number) => {
  expect(point.x).toBeCloseTo(x, 3);
  expect(point.y).toBeCloseTo(y, 3);
};

describe('bending an arm', () => {
  it('brings the grabbed point to the pointer and keeps the parts joined', () => {
    for (const [x, y] of [[60, 90], [-50, 70], [120, -40], [100, 80]]) {
      const bent = bendMotions(arm, 0, hand, { x, y })!;
      expectAt(show(bent, hand), x, y);
      const elbow = show(bent, { x: 100, y: 0 });
      expect(Math.hypot(elbow.x, elbow.y)).toBeCloseTo(100, 3);
      // The elbow stays on the same side
      expect(elbow.x * (y - elbow.y) - elbow.y * (x - elbow.x)).toBeGreaterThan(0);
      expect(getMotionPose(bent.child, 0)).toMatchObject({ x: 0, y: 0, scale: 1 });
    }
  });

  it('bends from a pose that is already moved, scaled and turned', () => {
    const posed = {
      parent: setMotionKey(arm.parent, 0, { x: 30, y: -10, scale: 1.5, rotation: 40 }),
      child: setMotionKey(arm.child, 0, { rotation: -70, scale: 0.8 }),
    };
    expectAt(show(bendMotions(posed, 0, show(posed, hand), { x: 90, y: 60 })!, hand), 90, 60);
  });

  it('stretches towards a point that is too far or too near', () => {
    expectAt(show(bendMotions(arm, 0, hand, { x: 0, y: 900 })!, hand), 0, 180);
    expectAt(show(bendMotions(arm, 0, hand, { x: 5, y: 0 })!, hand), 20, 0);
  });

  it('turns on without a jump when dragged all the way round', () => {
    let bent: BentMotions | null = null;
    let last = 0;
    const start = Math.atan2(80, 100);
    const radius = Math.hypot(100, 80);
    for (let i = 0; i <= 36; i++) {
      const a = start + (i * Math.PI) / 18;
      bent = bendMotions(arm, 0, hand, { x: Math.cos(a) * radius, y: Math.sin(a) * radius }, bent);
      const { rotation } = getMotionPose(bent!.parent, 0);
      expect(Math.abs(rotation - last)).toBeLessThan(20);
      last = rotation;
    }
    expect(last).toBeCloseTo(360, 3);
  });

  it('does nothing when the joints are in one place', () => {
    const child = createLayerMotion('fore', 0, { x: 0, y: 0 });
    expect(bendMotions({ ...arm, child }, 0, hand, { x: 1, y: 1 })).toBeNull();
  });
});

it('a layer inside of moving folders has its frame on the drawing and follows the pointer', () => {
  const outer = [
    setMotionKey(createLayerMotion('body', 0, { x: 10, y: 20 }), 0, { x: 40, rotation: 30 }),
    setMotionKey(createLayerMotion('upper', 0, { x: 50, y: 50 }), 0, { scale: 2, rotation: 60 }),
  ];
  const bounds = { x: 90, y: -10, width: 30, height: 100 };
  const getFrame = (motion = arm.child) =>
    getFrameInside(getMotionFrame(motion, getMotionPose(motion, 0), bounds), outer, 0);
  const frame = getFrame();
  const pivot = outer.reduceRight((p, m) => applyMotionPose(m, getMotionPose(m, 0), p), { x: 100, y: 0 });
  expectAt(frame, pivot.x, pivot.y);
  expect(frame).toMatchObject({ rotation: 90, left: -20, right: 40 });

  const change = { dx: 25, dy: -15, factor: 1, rotation: 90 };
  const moved = getFrame(dragMotion(arm.child, 0, 'move', getChangeInside(change, outer, 0)));
  expectAt(moved, frame.x + 25, frame.y - 15);
  expect(moved.rotation).toBeCloseTo(90);
});

it('Bend also works when the whole body is moved, and only for a drag inside of the frame', () => {
  const body = setMotionKey(createLayerMotion('body', 0, { x: 10, y: 20 }), 0, { x: 40, scale: 2, rotation: 30 });
  const toCanvas = (bones: BentMotions) =>
    applyMotionPose(body, getMotionPose(body, 0), show(bones, hand));
  const from = toCanvas(arm);
  const change = { dx: -50, dy: 40, factor: 1, rotation: 30 };
  const options = { isBending: true, from, previous: null };
  const outer = [body, arm.parent];
  const bent = dragInside(arm.child, outer, 0, 'move', change, options)!;
  expectAt(toCanvas({ parent: bent.parentDraft!, child: bent.draft }), from.x - 50, from.y + 40);

  const moved = dragInside(arm.child, outer, 0, 'move', change, { ...options, isBending: false })!;
  expect(moved.parentDraft).toBeNull();
  expectAt(toCanvas({ parent: arm.parent, child: moved.draft }), from.x - 50, from.y + 40);
  expect(dragInside(arm.child, outer, 0, 'rotate', change, options)!.parentDraft).toBeNull();
});
