import { describe, expect, it } from 'vitest';
import { isCpuCompatibilityModeError } from '../nativeEngineBridge';

// Replies of crates/ink-engine (engine/cpu_mode.rs, cpu/transform.rs) when the canvas runs on the
// CPU compatibility renderer.
const LIQUIFY_REPLY =
  'Liquify needs the GPU renderer; it is not available in CPU compatibility mode';
const WARP_REPLY =
  'Mesh, Puppet and Cage warps are not available in CPU compatibility mode; Free Transform and Perspective work';

describe('isCpuCompatibilityModeError', () => {
  it('recognizes the engine replies for GPU-only tools in every shape invoke rejects with', () => {
    expect(isCpuCompatibilityModeError(LIQUIFY_REPLY)).toBe(true);
    expect(isCpuCompatibilityModeError(WARP_REPLY)).toBe(true);
    expect(isCpuCompatibilityModeError(new Error(LIQUIFY_REPLY))).toBe(true);
    expect(isCpuCompatibilityModeError({ message: WARP_REPLY })).toBe(true);
  });

  it('leaves other failures to the regular messages', () => {
    expect(isCpuCompatibilityModeError('Selected layer(s) have no opaque pixels to transform')).toBe(
      false
    );
    expect(isCpuCompatibilityModeError('Timed out waiting for LiquifyBegin')).toBe(false);
    expect(isCpuCompatibilityModeError(null)).toBe(false);
    expect(isCpuCompatibilityModeError(undefined)).toBe(false);
    expect(isCpuCompatibilityModeError({})).toBe(false);
  });
});
