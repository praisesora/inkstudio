import type { LayerMotion } from '../types/editor';
import { applyMotionPose, getMotionPose, setMotionKey } from './layerMotion';

type Point = { x: number; y: number };

/** Shorter bones have no direction to turn, in canvas pixels */
const MIN_BONE_LENGTH = 0.5;

const angleOf = (from: Point, to: Point) => Math.atan2(to.y - from.y, to.x - from.x);
const distance = (a: Point, b: Point) => Math.hypot(b.x - a.x, b.y - a.y);
const along = (from: Point, angle: number, length: number): Point => ({
  x: from.x + Math.cos(angle) * length,
  y: from.y + Math.sin(angle) * length,
});
/** The same direction as `degrees`, without a jump of a full turn from `near` */
const unwrap = (degrees: number, near: number) =>
  degrees - Math.round((degrees - near) / 360) * 360;

export interface BentMotions {
  parent: LayerMotion;
  child: LayerMotion;
}

/**
 * Turns two parts, like an upper arm and the forearm inside of it, so that the grabbed point of the
 * forearm gets to `to` or as close as the arm reaches. The elbow stays on the side where it is.
 * `from` and `to` are points in the space around `parent`. `previous` is the result of the last
 * step of the same drag. `null` when a pivot is on the other one or on the grabbed point.
 */
export function bendMotions(
  { parent, child }: BentMotions,
  frame: number,
  from: Point,
  to: Point,
  previous: BentMotions | null = null
): BentMotions | null {
  const parentPose = getMotionPose(parent, frame);
  const childPose = getMotionPose(child, frame);
  const shoulder = applyMotionPose(parent, parentPose, { x: parent.pivotX, y: parent.pivotY });
  const elbow = applyMotionPose(
    parent,
    parentPose,
    applyMotionPose(child, childPose, { x: child.pivotX, y: child.pivotY })
  );
  const upper = distance(shoulder, elbow);
  const lower = distance(elbow, from);
  if (upper < MIN_BONE_LENGTH || lower < MIN_BONE_LENGTH) return null;

  const upperAngle = angleOf(shoulder, elbow);
  const lowerAngle = angleOf(elbow, from);
  const side = Math.sin(lowerAngle - upperAngle) < 0 ? -1 : 1;
  const reach = Math.max(
    Math.abs(upper - lower),
    1e-6,
    Math.min(upper + lower, distance(shoulder, to))
  );
  const direction = angleOf(shoulder, to);
  const cos = (upper * upper + reach * reach - lower * lower) / (2 * upper * reach);
  const nextUpperAngle = direction - side * Math.acos(Math.max(-1, Math.min(1, cos)));
  const nextElbow = along(shoulder, nextUpperAngle, upper);
  const nextLowerAngle = angleOf(nextElbow, along(shoulder, direction, reach));

  const parentTurn = ((nextUpperAngle - upperAngle) * 180) / Math.PI;
  const childTurn = ((nextLowerAngle - lowerAngle) * 180) / Math.PI - parentTurn;
  const turn = (motion: LayerMotion, rotation: number, last: LayerMotion | undefined) =>
    setMotionKey(motion, frame, {
      rotation: unwrap(rotation, getMotionPose(last ?? motion, frame).rotation),
    });
  return {
    parent: turn(parent, parentPose.rotation + parentTurn, previous?.parent),
    child: turn(child, childPose.rotation + childTurn, previous?.child),
  };
}
