import type React from 'react';
import { describe, expect, it } from 'vitest';
import { extractCoalescedEvents } from '../types';

function makePointerEvent(
  props: Partial<PointerEvent> & {
    clientX: number;
    clientY: number;
    type?: string;
    pointerId?: number;
    coalesced?: Partial<PointerEvent>[];
  }
): React.PointerEvent<HTMLElement> {
  const native = {
    type: props.type ?? 'pointermove',
    pointerId: props.pointerId ?? 1,
    clientX: props.clientX,
    clientY: props.clientY,
    getCoalescedEvents: props.coalesced
      ? () => props.coalesced as PointerEvent[]
      : undefined,
  } as unknown as PointerEvent;

  return { nativeEvent: native } as React.PointerEvent<HTMLElement>;
}

describe('extractCoalescedEvents', () => {
  it('preserves valid rapid coalesced move bursts (including fast flicks)', () => {
    const coalesced = [
      { pointerId: 7, clientX: 200, clientY: 300 },
      { pointerId: 7, clientX: 340, clientY: 280 },
      { pointerId: 7, clientX: 480, clientY: 260 },
      { pointerId: 7, clientX: 620, clientY: 240 },
    ];
    const ev = makePointerEvent({
      pointerId: 7,
      clientX: 620,
      clientY: 240,
      coalesced,
    });

    const out = extractCoalescedEvents(ev);
    expect(out).toHaveLength(4);
    expect(out.map((p) => [p.clientX, p.clientY])).toEqual([
      [200, 300],
      [340, 280],
      [480, 260],
      [620, 240],
    ]);
  });

  it('always returns [native] for pointerdown', () => {
    const ev = makePointerEvent({
      type: 'pointerdown',
      pointerId: 3,
      clientX: 400,
      clientY: 300,
      coalesced: [
        { pointerId: 3, clientX: 10, clientY: 10 },
        { pointerId: 3, clientX: 400, clientY: 300 },
      ],
    });
    const out = extractCoalescedEvents(ev);
    expect(out).toEqual([ev.nativeEvent]);
  });

  it('falls back to [native] when an intermediate coalesced packet is uninitialized (0, 0)', () => {
    const ev = makePointerEvent({
      pointerId: 5,
      clientX: 520,
      clientY: 360,
      coalesced: [
        { pointerId: 5, clientX: 500, clientY: 350 },
        { pointerId: 5, clientX: 0, clientY: 0 },
        { pointerId: 5, clientX: 520, clientY: 360 },
      ],
    });
    const out = extractCoalescedEvents(ev);
    expect(out).toEqual([ev.nativeEvent]);
  });

  it('falls back to [native] when an intermediate coalesced packet has a mismatched pointerId or non-finite coords', () => {
    const mismatchEv = makePointerEvent({
      pointerId: 5,
      clientX: 520,
      clientY: 360,
      coalesced: [
        { pointerId: 5, clientX: 500, clientY: 350 },
        { pointerId: 9, clientX: 510, clientY: 355 },
        { pointerId: 5, clientX: 520, clientY: 360 },
      ],
    });
    expect(extractCoalescedEvents(mismatchEv)).toEqual([mismatchEv.nativeEvent]);

    const nanEv = makePointerEvent({
      pointerId: 5,
      clientX: 520,
      clientY: 360,
      coalesced: [
        { pointerId: 5, clientX: Number.NaN, clientY: 350 },
        { pointerId: 5, clientX: 520, clientY: 360 },
      ],
    });
    expect(extractCoalescedEvents(nanEv)).toEqual([nanEv.nativeEvent]);
  });

  it('falls back to [native] when an interior coalesced packet teleports away and immediately snaps back', () => {
    const spikeEv = makePointerEvent({
      pointerId: 2,
      clientX: 520,
      clientY: 355,
      coalesced: [
        { pointerId: 2, clientX: 500, clientY: 350 },
        { pointerId: 2, clientX: 120, clientY: 740 },
        { pointerId: 2, clientX: 520, clientY: 355 },
      ],
    });
    expect(extractCoalescedEvents(spikeEv)).toEqual([spikeEv.nativeEvent]);
  });
});
