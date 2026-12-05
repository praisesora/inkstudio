import * as THREE from 'three';
import { Studio3DLightingState, Studio3DMaterialState } from './studio3DTypes';

export interface Studio3DSurfaceUniforms {
  uSubsurface: { value: number };
  uScatterColor: { value: THREE.Color };
  uShadowTintColor: { value: THREE.Color };
  uShadowTintDepth: { value: number };
  uBounceColor: { value: THREE.Color };
  uBounceIntensity: { value: number };
  uRimColor: { value: THREE.Color };
  uRimIntensity: { value: number };
  uRimPower: { value: number };
  uCelEnabled: { value: number };
  uCelSteps: { value: number };
  uCelSoftness: { value: number };
  uCelShadowColor: { value: THREE.Color };
}

export function createStudio3DSurfaceUniforms(): Studio3DSurfaceUniforms {
  return {
    uSubsurface: { value: 0.08 },
    uScatterColor: { value: new THREE.Color('#b78972') },
    uShadowTintColor: { value: new THREE.Color('#2c354f') },
    uShadowTintDepth: { value: 0.24 },
    uBounceColor: { value: new THREE.Color('#9c8672') },
    uBounceIntensity: { value: 0.32 },
    uRimColor: { value: new THREE.Color('#d9ecff') },
    uRimIntensity: { value: 0.16 },
    uRimPower: { value: 3.0 },
    uCelEnabled: { value: 0.0 },
    uCelSteps: { value: 2.0 },
    uCelSoftness: { value: 0.04 },
    uCelShadowColor: { value: new THREE.Color('#8f8ba5') },
  };
}

export function syncStudio3DSurfaceMaterial(
  mat: THREE.MeshPhysicalMaterial,
  uniforms: Studio3DSurfaceUniforms,
  material: Studio3DMaterialState,
  lighting: Studio3DLightingState,
  override?: Partial<Studio3DMaterialState> | null
): void {
  const effective: Studio3DMaterialState = override
    ? { ...material, ...override }
    : material;

  mat.color.set(effective.color);
  mat.roughness = effective.celEnabled ? 0.92 : effective.roughness;
  mat.metalness = effective.celEnabled ? 0.0 : effective.metalness;
  mat.specularIntensity = effective.celEnabled ? 0.0 : effective.specular;
  mat.envMapIntensity = effective.celEnabled ? 0.0 : 0.15 + effective.reflection * 1.45;
  mat.clearcoat = effective.celEnabled ? 0.0 : Math.min(1, effective.reflection * 0.65);
  mat.clearcoatRoughness = Math.max(0.05, effective.roughness * 0.55);

  uniforms.uSubsurface.value = effective.celEnabled ? 0.0 : effective.subsurface;
  uniforms.uScatterColor.value.set(effective.scatterColor);
  uniforms.uShadowTintColor.value.set(lighting.shadow.color);
  uniforms.uShadowTintDepth.value = lighting.shadow.depth;
  uniforms.uBounceColor.value.set(lighting.bounce.color);
  uniforms.uBounceIntensity.value = lighting.bounce.intensity;
  uniforms.uRimColor.value.set(lighting.rim.color);
  uniforms.uRimIntensity.value = effective.celEnabled ? lighting.rim.intensity * 0.45 : lighting.rim.intensity;
  uniforms.uRimPower.value = lighting.rim.power;
  uniforms.uCelEnabled.value = effective.celEnabled ? 1.0 : 0.0;
  uniforms.uCelSteps.value = Math.max(2, Math.min(5, Math.round(effective.celSteps)));
  uniforms.uCelSoftness.value = Math.max(0.008, Math.min(0.35, effective.celSoftness));
  uniforms.uCelShadowColor.value.set(effective.celShadowColor);
}

/**
 * Creates a MeshPhysicalMaterial augmented via `onBeforeCompile` with live uniforms for:
 *  - Chromatic Terminator Subsurface Scattering (skin translucency)
 *  - Painterly Shadow Hue Tinting (Light Sphere style)
 *  - Upward Studio Bounce Fill
 *  - Grazing Fresnel Rim Accent
 *  - Multi-Light Cel / Toon Band Quantization
 * Zero shader recompilations when scrubbing sliders!
 */
export function createStudio3DSurfaceMaterial(
  uniforms: Studio3DSurfaceUniforms
): THREE.MeshPhysicalMaterial {
  const mat = new THREE.MeshPhysicalMaterial({
    color: new THREE.Color('#dedcd8'),
    roughness: 0.62,
    metalness: 0.0,
    specularIntensity: 0.3,
    clearcoat: 0.06,
    clearcoatRoughness: 0.35,
    envMapIntensity: 0.35,
  });

  mat.customProgramCacheKey = () => 'studio3d-pbr-sss-cel-v2';
  mat.onBeforeCompile = (shader) => {
    Object.assign(shader.uniforms, uniforms);

    shader.vertexShader = shader.vertexShader
      .replace(
        '#include <common>',
        `#include <common>
        varying vec3 vStudioWorldNormal;`
      )
      .replace(
        '#include <defaultnormal_vertex>',
        `#include <defaultnormal_vertex>
        vStudioWorldNormal = normalize( ( vec4( transformedNormal, 0.0 ) * viewMatrix ).xyz );`
      );

    shader.fragmentShader = shader.fragmentShader
      .replace(
        '#include <common>',
        `#include <common>
        varying vec3 vStudioWorldNormal;
        uniform float uSubsurface;
        uniform vec3 uScatterColor;
        uniform vec3 uShadowTintColor;
        uniform float uShadowTintDepth;
        uniform vec3 uBounceColor;
        uniform float uBounceIntensity;
        uniform vec3 uRimColor;
        uniform float uRimIntensity;
        uniform float uRimPower;
        uniform float uCelEnabled;
        uniform float uCelSteps;
        uniform float uCelSoftness;
        uniform vec3 uCelShadowColor;`
      )
      .replace(
        '#include <opaque_fragment>',
        `
        {
          vec3 wN = normalize( vStudioWorldNormal );
          float directLum = dot( reflectedLight.directDiffuse, vec3( 0.2126, 0.7152, 0.0722 ) );
          float baseLum = max( 0.08, dot( diffuseColor.rgb, vec3( 0.2126, 0.7152, 0.0722 ) ) );
          float litRatio = clamp( directLum / ( baseLum * 0.72 ), 0.0, 2.0 );
          float nDotV = clamp( dot( normalize( geometryNormal ), normalize( geometryViewDir ) ), 0.0, 1.0 );

          if ( uCelEnabled > 0.5 ) {
            // Multi-light stepped cel shading preserving dynamic light color & real shadow maps
            float steps = max( 2.0, uCelSteps );
            float n = clamp( litRatio * 0.92, 0.0, 1.0 );
            float quantized = 0.0;
            float bands = steps - 1.0;
            for ( int i = 1; i < 6; i++ ) {
              float fi = float( i );
              if ( fi <= bands ) {
                float threshold = ( fi - 0.5 ) / steps;
                quantized += smoothstep( threshold - uCelSoftness, threshold + uCelSoftness, n );
              }
            }
            quantized /= bands;

            // Preserve tint of strongest direct lights without overblowing white highlights
            vec3 lightTint = directLum > 0.004
              ? clamp( reflectedLight.directDiffuse / max( directLum, 0.004 ), 0.5, 1.6 )
              : vec3( 1.0 );
            vec3 litCol = diffuseColor.rgb * mix( vec3( 1.0 ), lightTint, 0.55 ) * 0.96;
            vec3 shdCol = uCelShadowColor * mix( vec3( 1.0 ), diffuseColor.rgb, 0.28 );
            outgoingLight = mix( shdCol, litCol, quantized );

            // Optional crisp cel rim highlight
            float celRim = smoothstep( 0.65, 0.78, pow( max( 0.0001, 1.0 - nDotV ), max( 1.5, uRimPower ) ) );
            outgoingLight += uRimColor * celRim * uRimIntensity * 0.45;
          } else {
            // 1. Chromatic Terminator Subsurface Scattering (warm skin / translucent scatter)
            if ( uSubsurface > 0.001 ) {
              float sssBand = smoothstep( 0.0, 0.16, litRatio ) * ( 1.0 - smoothstep( 0.18, 0.78, litRatio ) );
              float wrapGlow = pow( max( 0.0001, 1.0 - nDotV ), 2.2 ) * smoothstep( 0.02, 0.55, litRatio );
              outgoingLight += uScatterColor * ( 0.45 + 0.55 * diffuseColor.rgb ) * uSubsurface * ( sssBand * 1.15 + wrapGlow * 0.34 );
            }

            // 2. Painterly Shadow Tint (Light Sphere style shadow hue fill)
            if ( uShadowTintDepth > 0.001 ) {
              float shadowMask = 1.0 - smoothstep( 0.02, 0.48, litRatio );
              vec3 tintedShadow = outgoingLight * ( 1.0 - shadowMask * uShadowTintDepth * 0.35 )
                + uShadowTintColor * diffuseColor.rgb * shadowMask * uShadowTintDepth * 0.34;
              outgoingLight = mix( outgoingLight, tintedShadow, shadowMask );
            }

            // 3. Upward Studio Bounce Fill (soft glow on underside planes, stronger in shadow)
            if ( uBounceIntensity > 0.001 ) {
              float downFacing = pow( max( 0.0001, clamp( -wN.y * 0.5 + 0.5, 0.0, 1.0 ) ), 1.75 );
              float inShadowBoost = mix( 1.0, 0.35, smoothstep( 0.1, 0.85, litRatio ) );
              outgoingLight += diffuseColor.rgb * uBounceColor * downFacing * inShadowBoost * uBounceIntensity * 0.38;
            }

            // 4. Grazing Fresnel Rim / Backlight Accent
            if ( uRimIntensity > 0.001 ) {
              float fresnel = pow( max( 0.0001, 1.0 - nDotV ), uRimPower );
              outgoingLight += uRimColor * fresnel * uRimIntensity * 0.52;
            }
          }
        }
        #include <opaque_fragment>`
      );
  };

  return mat;
}

/**
 * Lightweight override material for the Normal + Linear Depth pass used by
 * the GPU Screen-Space Sobel Ink Outline detector.
 */
export function createNormalDepthOverrideMaterial(): THREE.ShaderMaterial {
  return new THREE.ShaderMaterial({
    uniforms: {
      uCameraNear: { value: 0.1 },
      uCameraFar: { value: 30.0 },
      uIsOrtho: { value: 0.0 },
    },
    vertexShader: /* glsl */ `
      varying vec3 vViewNormal;
      varying float vViewDepth;
      void main() {
        vec4 mvPos = modelViewMatrix * vec4( position, 1.0 );
        vViewNormal = normalize( normalMatrix * normal );
        vViewDepth = -mvPos.z;
        gl_Position = projectionMatrix * mvPos;
      }
    `,
    fragmentShader: /* glsl */ `
      uniform float uCameraNear;
      uniform float uCameraFar;
      uniform float uIsOrtho;
      varying vec3 vViewNormal;
      varying float vViewDepth;
      void main() {
        vec3 n = normalize( vViewNormal ) * 0.5 + 0.5;
        float d = clamp( ( vViewDepth - uCameraNear ) / max( 0.001, uCameraFar - uCameraNear ), 0.0, 1.0 );
        gl_FragColor = vec4( n, max( 0.004, d ) );
      }
    `,
    side: THREE.FrontSide,
  });
}

export interface Studio3DPostUniforms {
  tDiffuse: { value: THREE.Texture | null };
  tNormalDepth: { value: THREE.Texture | null };
  uResolution: { value: THREE.Vector2 };
  uExposure: { value: number };
  uContrast: { value: number };
  uSaturation: { value: number };
  uBwMode: { value: number };
  uOutlineEnabled: { value: number };
  uOutlineColor: { value: THREE.Color };
  uOutlineWidth: { value: number };
  uOutlineSensitivity: { value: number };
  uBgMode: { value: number }; // 0=vignette, 1=solid, 2=sky, 3=transparent
  uBgColor: { value: THREE.Color };
  uSkyColor: { value: THREE.Color };
  uGroundColor: { value: THREE.Color };
  uCelEnabled: { value: number };
}

/**
 * Fullscreen post-processing composite shader:
 *  - Studio backdrop (vignette / solid / sky dome gradient / transparent alpha)
 *  - Exposure + ACES Filmic tone mapping + sRGB conversion
 *  - Perceptual S-curve contrast + Saturation + B&W Value Study mode
 *  - Crisp GPU Sobel Normal+Depth Ink Outlines (silhouette + eyelids/nose/lips/planes)
 */
export function createStudio3DPostMaterial(): {
  material: THREE.ShaderMaterial;
  uniforms: Studio3DPostUniforms;
} {
  const uniforms: Studio3DPostUniforms = {
    tDiffuse: { value: null },
    tNormalDepth: { value: null },
    uResolution: { value: new THREE.Vector2(512, 512) },
    uExposure: { value: 1.0 },
    uContrast: { value: 1.08 },
    uSaturation: { value: 1.0 },
    uBwMode: { value: 0.0 },
    uOutlineEnabled: { value: 0.0 },
    uOutlineColor: { value: new THREE.Color('#912914') },
    uOutlineWidth: { value: 1.45 },
    uOutlineSensitivity: { value: 0.72 },
    uBgMode: { value: 0 },
    uBgColor: { value: new THREE.Color('#2b2d30') },
    uSkyColor: { value: new THREE.Color('#6f85a6') },
    uGroundColor: { value: new THREE.Color('#4e4138') },
    uCelEnabled: { value: 0.0 },
  };

  const material = new THREE.ShaderMaterial({
    uniforms: uniforms as unknown as Record<string, THREE.IUniform>,
    depthTest: false,
    depthWrite: false,
    transparent: true,
    vertexShader: /* glsl */ `
      varying vec2 vUv;
      void main() {
        vUv = uv;
        gl_Position = vec4( position.xy, 0.0, 1.0 );
      }
    `,
    fragmentShader: /* glsl */ `
      uniform sampler2D tDiffuse;
      uniform sampler2D tNormalDepth;
      uniform vec2 uResolution;
      uniform float uExposure;
      uniform float uContrast;
      uniform float uSaturation;
      uniform float uBwMode;
      uniform float uOutlineEnabled;
      uniform vec3 uOutlineColor;
      uniform float uOutlineWidth;
      uniform float uOutlineSensitivity;
      uniform float uBgMode;
      uniform vec3 uBgColor;
      uniform vec3 uSkyColor;
      uniform vec3 uGroundColor;
      uniform float uCelEnabled;

      varying vec2 vUv;

      vec3 acesFilm( vec3 x ) {
        float a = 2.51;
        float b = 0.03;
        float c = 2.43;
        float d = 0.59;
        float e = 0.14;
        return clamp( ( x * ( a * x + b ) ) / ( x * ( c * x + d ) + e ), 0.0, 1.0 );
      }

      vec3 linearToSrgbVec( vec3 lin ) {
        vec3 lo = lin * 12.92;
        vec3 hi = 1.055 * pow( max( lin, vec3( 0.0001 ) ), vec3( 1.0 / 2.4 ) ) - 0.055;
        return mix( lo, hi, step( vec3( 0.0031308 ), lin ) );
      }

      vec3 applyContrastCurve( vec3 srgb, float ctr ) {
        if ( abs( ctr - 1.0 ) < 0.005 ) return srgb;
        vec3 c = clamp( srgb, 0.0, 1.0 );
        vec3 lo = 0.5 * pow( max( vec3( 0.0001 ), 2.0 * c ), vec3( ctr ) );
        vec3 hi = 1.0 - 0.5 * pow( max( vec3( 0.0001 ), 2.0 * ( 1.0 - c ) ), vec3( ctr ) );
        return mix( lo, hi, step( vec3( 0.5 ), c ) );
      }

      vec3 computeBackground( vec2 uv ) {
        if ( uBgMode > 1.5 && uBgMode < 2.5 ) {
          // Smooth sky-to-ground atmospheric gradient
          vec3 horizon = mix( uGroundColor, uSkyColor, 0.48 ) * 1.18;
          vec3 col = uv.y < 0.45
            ? mix( uGroundColor, horizon, smoothstep( 0.0, 0.45, uv.y ) )
            : mix( horizon, uSkyColor, smoothstep( 0.45, 1.0, uv.y ) );
          return linearToSrgbVec( clamp( col, 0.0, 1.0 ) );
        }
        vec3 baseBg = linearToSrgbVec( clamp( uBgColor, 0.0, 1.0 ) );
        if ( uBgMode < 0.5 ) {
          // Subtle gallery studio vignette
          vec2 d = ( uv - 0.5 ) * vec2( 1.25, 1.15 );
          float vig = clamp( 1.0 - dot( d, d ) * 0.62, 0.45, 1.08 );
          return clamp( baseBg * ( 0.72 + vig * 0.42 ), 0.0, 1.0 );
        }
        return baseBg;
      }

      void main() {
        vec4 src = texture2D( tDiffuse, vUv );
        float fgAlpha = clamp( src.a, 0.0, 1.0 );

        // Unpremultiply safely if alpha > 0
        vec3 fgLin = fgAlpha > 0.002 ? src.rgb / max( fgAlpha, 0.002 ) : vec3( 0.0 );
        fgLin *= uExposure;

        // In Cel mode use gentle shoulder so flat whites stay crisp & bright like illustration paper
        vec3 fgMapped = uCelEnabled > 0.5
          ? clamp( fgLin / ( 1.0 + fgLin * 0.16 ), 0.0, 1.0 )
          : acesFilm( fgLin );
        vec3 fgSrgb = linearToSrgbVec( fgMapped );

        // Perceptual S-curve contrast
        fgSrgb = applyContrastCurve( fgSrgb, uContrast );

        // Saturation & B&W Value Study
        float luma = dot( fgSrgb, vec3( 0.2126, 0.7152, 0.0722 ) );
        float effSat = uBwMode > 0.5 ? 0.0 : uSaturation;
        fgSrgb = clamp( mix( vec3( luma ), fgSrgb, effSat ), 0.0, 1.0 );

        // Compute backdrop (unless transparent export mode uBgMode >= 2.5)
        vec3 bgSrgb = computeBackground( vUv );
        if ( uBwMode > 0.5 ) {
          float bgLuma = dot( bgSrgb, vec3( 0.2126, 0.7152, 0.0722 ) );
          bgSrgb = vec3( bgLuma );
        }

        vec3 finalRgb = uBgMode > 2.5 ? fgSrgb : mix( bgSrgb, fgSrgb, fgAlpha );
        float finalAlpha = uBgMode > 2.5 ? fgAlpha : 1.0;

        // Crisp GPU Screen-Space Sobel Normal + Depth Ink Outline (Reference Image 3 look!)
        if ( uOutlineEnabled > 0.5 ) {
          vec2 texel = ( 1.0 / max( uResolution, vec2( 1.0 ) ) ) * uOutlineWidth;
          vec4 ndTL = texture2D( tNormalDepth, vUv + vec2( -texel.x,  texel.y ) );
          vec4 ndTC = texture2D( tNormalDepth, vUv + vec2(      0.0,  texel.y ) );
          vec4 ndTR = texture2D( tNormalDepth, vUv + vec2(  texel.x,  texel.y ) );
          vec4 ndML = texture2D( tNormalDepth, vUv + vec2( -texel.x,      0.0 ) );
          vec4 ndMC = texture2D( tNormalDepth, vUv );
          vec4 ndMR = texture2D( tNormalDepth, vUv + vec2(  texel.x,      0.0 ) );
          vec4 ndBL = texture2D( tNormalDepth, vUv + vec2( -texel.x, -texel.y ) );
          vec4 ndBC = texture2D( tNormalDepth, vUv + vec2(      0.0, -texel.y ) );
          vec4 ndBR = texture2D( tNormalDepth, vUv + vec2(  texel.x, -texel.y ) );

          // Check whether any neighbor covers foreground geometry (alpha/depth > 0)
          float covMax = max(
            max( max( ndTL.a, ndTC.a ), max( ndTR.a, ndML.a ) ),
            max( max( ndMC.a, ndMR.a ), max( max( ndBL.a, ndBC.a ), ndBR.a ) )
          );

          if ( covMax > 0.001 ) {
            // Silhouette edge via binary coverage + depth jump
            float mTL = step( 0.001, ndTL.a );
            float mTC = step( 0.001, ndTC.a );
            float mTR = step( 0.001, ndTR.a );
            float mML = step( 0.001, ndML.a );
            float mMR = step( 0.001, ndMR.a );
            float mBL = step( 0.001, ndBL.a );
            float mBC = step( 0.001, ndBC.a );
            float mBR = step( 0.001, ndBR.a );

            float covGx = -mTL - 2.0 * mML - mBL + mTR + 2.0 * mMR + mBR;
            float covGy = -mTL - 2.0 * mTC - mTR + mBL + 2.0 * mBC + mBR;
            float silEdge = clamp( length( vec2( covGx, covGy ) ) * 0.55, 0.0, 1.0 );

            // Depth discontinuity (internal overlapping contours: nose over cheek, chin over neck, ears)
            float dGx = -ndTL.a - 2.0 * ndML.a - ndBL.a + ndTR.a + 2.0 * ndMR.a + ndBR.a;
            float dGy = -ndTL.a - 2.0 * ndTC.a - ndTR.a + ndBL.a + 2.0 * ndBC.a + ndBR.a;
            float depthEdge = length( vec2( dGx, dGy ) ) * 16.0 * uOutlineSensitivity;

            // Normal crease discontinuity (eyelids, lips, nostrils, ear folds, Asaro planes)
            vec3 nGx = -ndTL.rgb - 2.0 * ndML.rgb - ndBL.rgb + ndTR.rgb + 2.0 * ndMR.rgb + ndBR.rgb;
            vec3 nGy = -ndTL.rgb - 2.0 * ndTC.rgb - ndTR.rgb + ndBL.rgb + 2.0 * ndBC.rgb + ndBR.rgb;
            float normalEdge = ( length( nGx ) + length( nGy ) ) * 0.52 * uOutlineSensitivity;

            // Suppress noisy micro-creases on background pixels
            float innerMask = step( 0.001, ndMC.a );
            float rawEdge = max( silEdge, max( depthEdge, normalEdge ) * innerMask );
            float edgeAlpha = smoothstep( 0.34, 0.72, rawEdge );

            vec3 inkSrgb = linearToSrgbVec( clamp( uOutlineColor, 0.0, 1.0 ) );
            if ( uBwMode > 0.5 ) {
              float inkLuma = dot( inkSrgb, vec3( 0.2126, 0.7152, 0.0722 ) );
              inkSrgb = vec3( inkLuma );
            }
            if ( uBgMode > 2.5 ) {
              // Exact Porter-Duff straight-alpha source-over so anti-aliased silhouette ink has zero dark halo on transparent exports
              float outA = edgeAlpha + finalAlpha * ( 1.0 - edgeAlpha );
              finalRgb = outA > 0.001
                ? ( inkSrgb * edgeAlpha + finalRgb * finalAlpha * ( 1.0 - edgeAlpha ) ) / outA
                : vec3( 0.0 );
              finalAlpha = outA;
            } else {
              finalRgb = mix( finalRgb, inkSrgb, edgeAlpha );
            }
          }
        }

        gl_FragColor = vec4( finalRgb, finalAlpha );
      }
    `,
  });

  return { material, uniforms };
}

/**
 * Generates a lightweight procedural studio softbox environment cubemap via PMREMGenerator
 * so Metalness / Specular / Reflection sliders produce realistic silky highlights with zero external HDRI downloads.
 */
export function createStudioEnvironmentMap(renderer: THREE.WebGLRenderer): THREE.WebGLRenderTarget | null {
  try {
    const pmrem = new THREE.PMREMGenerator(renderer);
    pmrem.compileEquirectangularShader();

    const envScene = new THREE.Scene();
    envScene.background = new THREE.Color(0x181a1f);

    // Overhead studio softbox
    const topGeo = new THREE.PlaneGeometry(8, 8);
    const topMat = new THREE.MeshBasicMaterial({ color: 0xffffff, side: THREE.DoubleSide });
    const topBox = new THREE.Mesh(topGeo, topMat);
    topBox.position.set(0, 6, 1);
    topBox.rotation.x = Math.PI / 2;
    envScene.add(topBox);

    // Warm key softbox panel (left-front)
    const keyGeo = new THREE.PlaneGeometry(5, 6);
    const keyMat = new THREE.MeshBasicMaterial({ color: 0xffecd6, side: THREE.DoubleSide });
    const keyBox = new THREE.Mesh(keyGeo, keyMat);
    keyBox.position.set(-5.5, 2.2, 4.5);
    keyBox.lookAt(0, 0, 0);
    envScene.add(keyBox);

    // Cool fill softbox panel (right)
    const fillGeo = new THREE.PlaneGeometry(5, 6);
    const fillMat = new THREE.MeshBasicMaterial({ color: 0x8bb6e8, side: THREE.DoubleSide });
    const fillBox = new THREE.Mesh(fillGeo, fillMat);
    fillBox.position.set(6, 1.5, 2.5);
    fillBox.lookAt(0, 0, 0);
    envScene.add(fillBox);

    // Subtle warm ground bounce card
    const floorGeo = new THREE.PlaneGeometry(12, 12);
    const floorMat = new THREE.MeshBasicMaterial({ color: 0x3b3530, side: THREE.DoubleSide });
    const floorCard = new THREE.Mesh(floorGeo, floorMat);
    floorCard.position.set(0, -5, 0);
    floorCard.rotation.x = -Math.PI / 2;
    envScene.add(floorCard);

    const rt = pmrem.fromScene(envScene, 0.04);

    topGeo.dispose();
    topMat.dispose();
    keyGeo.dispose();
    keyMat.dispose();
    fillGeo.dispose();
    fillMat.dispose();
    floorGeo.dispose();
    floorMat.dispose();
    pmrem.dispose();

    return rt;
  } catch {
    return null;
  }
}
