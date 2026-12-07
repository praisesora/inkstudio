// Engine command forwarding shared by the Windows and macOS hosts (`include!`d into each).
// Each host defines `RUNTIME` with `engine` and `composition_mode` fields.

    pub fn set_occluded_rects(rects: Vec<UiRect>) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                // `EngineHandle::send_command` updates `SharedHitTest` once with zero Vec clone.
                rt.engine
                    .send_command(EngineCommand::SetOccludedRects(rects));
            }
        }
    }

    pub fn set_document(width: u32, height: u32, show_checkerboard: bool) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetDocumentSize {
                    width,
                    height,
                    show_checkerboard,
                });
            }
        }
    }

    pub fn set_appearance(matte_rgba: [f32; 4], show_checkerboard: bool) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetMatteColor(matte_rgba));
                rt.engine
                    .send_command(EngineCommand::SetShowCheckerboard(show_checkerboard));
            }
        }
    }

    pub fn set_display_config(config: CompositorDisplayConfig) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetDisplayConfig(config));
            }
        }
    }

    pub fn invalidate_compositor_cache() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::InvalidateCompositorCache);
            }
        }
    }

    /// Executes headless document-space GPU flattening on the running DX12 render thread
    /// without holding the global `RUNTIME` mutex while waiting for GPU completion.
    pub fn render_document_flattened(
        doc_id: Option<String>,
        options: FlattenOptions,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine.send_command(EngineCommand::RenderDocumentFlattened {
                doc_id,
                options,
                reply: tx,
            });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(30))
            .map_err(|_| "Timed out waiting for GPU document flatten".to_string())?
    }

    /// Executes a GPU-accurate single-layer thumbnail render on the DX12 render thread.
    pub fn render_layer_thumbnail_gpu(
        doc_id: Option<String>,
        layer_id: String,
        max_dim: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine.send_command(EngineCommand::RenderLayerThumbnail {
                doc_id,
                layer_id,
                max_dim,
                reply: tx,
            });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for GPU layer thumbnail".to_string())?
    }

    pub fn set_camera(camera: CameraState) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetCamera(camera));
            }
        }
    }

    pub fn set_cursor(config: CursorConfig) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetCursorConfig(config));
            }
        }
    }

    pub fn set_cursor_shape(shape: Option<ink_engine::CursorShape>) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetCursorShape(shape.map(Box::new)));
            }
        }
    }

    pub fn set_brush(params: BrushParams) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetBrushParams(params));
            }
        }
    }

    pub fn set_full_brush(config: NativeBrushConfig) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetFullBrushConfig(Box::new(config)));
            }
        }
    }

    pub fn clean_dirty_brush(preset_key: Option<String>) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::CleanDirtyBrush(preset_key));
            }
        }
    }

    pub fn set_mask_mode(enabled: bool) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetMaskMode(enabled));
            }
        }
    }

    pub fn render_brush_preview(
        brush: NativeBrushConfig,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine.send_command(EngineCommand::RenderBrushPreview {
                brush: Box::new(brush),
                width,
                height,
                reply: tx,
            });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "Timed out waiting for GPU brush preview".to_string())?
    }

    pub fn render_scratchpad_preview(
        brush: NativeBrushConfig,
        strokes: Vec<ScratchpadStrokeInput>,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine.send_command(EngineCommand::RenderScratchpadPreview {
                brush: Box::new(brush),
                strokes,
                width,
                height,
                reply: tx,
            });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "Timed out waiting for GPU scratchpad preview".to_string())?
    }

    pub fn set_pressure_curve(curve: GlobalPressureCurve) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetGlobalPressureCurve(curve));
            }
        }
    }

    pub fn set_rulers(
        straight: Option<StraightRulerConfig>,
        perspective: Option<PerspectiveRulerConfig>,
    ) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetRulers {
                    straight,
                    perspective,
                });
            }
        }
    }

    pub fn set_symmetry_ruler(config: Option<SymmetryRulerConfig>) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetSymmetryRuler(config));
            }
        }
    }

    pub fn set_stabilizer_mode(mode: StabilizerMode, pull_string_radius_px: f32) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetStabilizerMode {
                    mode,
                    pull_string_radius_px,
                });
            }
        }
    }

    pub fn set_cursor_pro_options(options: CursorProConfig) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetCursorProOptions(options.into()));
            }
        }
    }

    pub fn upload_brush_texture(
        hash: String,
        kind: BrushTextureKind,
        is_png: bool,
        width: u32,
        height: u32,
        data: Vec<u8>,
    ) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::UploadBrushTexture {
                    hash,
                    kind,
                    is_png,
                    width,
                    height,
                    data,
                });
            }
        }
    }

    pub fn set_policy(policy: InteractionPolicy) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                // `EngineHandle::send_command` updates `SharedHitTest` once synchronously.
                rt.engine
                    .send_command(EngineCommand::SetInteractionPolicy(policy));
            }
        }
    }

    pub fn set_collab_points_enabled(enabled: bool) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetCollabPointsEnabled(enabled));
            }
        }
    }

    pub fn clear_canvas() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::ClearCanvas);
            }
        }
    }

    pub fn sync_active_document() {
        // Every native document mutation path funnels through here: journal its pixels.
        crate::raster_journal::notify_history_changed();
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SyncActiveDocument);
            }
        }
    }

    pub fn set_vram_budget(budget_bytes: u64) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::SetVramBudget(budget_bytes));
            }
        }
    }

    pub fn flush_gpu_pool() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::FlushGpuPool);
            }
        }
    }

    pub fn gpu_pool_stats() -> GpuPoolStats {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                return rt.engine.gpu_pool_stats();
            }
        }
        GpuPoolStats::default()
    }

    pub fn get_diagnostics() -> EngineDiagnostics {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                let mut diag = rt.engine.diagnostics();
                diag.composition_mode = rt.composition_mode.clone();
                return diag;
            }
        }
        EngineDiagnostics::default()
    }

    pub fn retouch_session() -> Arc<Mutex<RetouchSession>> {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                return rt.engine.retouch_session();
            }
        }
        Arc::clone(&FALLBACK_RETOUCH_SESSION)
    }

    pub fn liquify_begin(
        multi_layer: bool,
        layer_ids: Option<Vec<String>>,
    ) -> Result<Vec<String>, String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine.send_command(EngineCommand::LiquifyBegin {
                multi_layer,
                layer_ids,
                reply: tx,
            });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for LiquifyBegin".to_string())?
    }

    pub fn liquify_step(step: LiquifyStepParams) -> Result<RectI32, String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine
                .send_command(EngineCommand::LiquifyStep { step, reply: tx });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for LiquifyStep".to_string())?
    }

    pub fn liquify_commit() -> Result<(Vec<String>, RectI32), String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine
                .send_command(EngineCommand::LiquifyCommit { reply: tx });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(20))
            .map_err(|_| "Timed out waiting for LiquifyCommit".to_string())?
    }

    pub fn liquify_cancel() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::LiquifyCancel);
            }
        }
    }

    pub fn transform_begin(
        mode: TransformMode,
        layer_ids: Option<Vec<String>>,
    ) -> Result<TransformSessionSnapshot, String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine.send_command(EngineCommand::TransformBegin {
                mode,
                layer_ids,
                reply: tx,
            });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(15))
            .map_err(|_| "Timed out waiting for TransformBegin".to_string())?
    }

    pub fn transform_update(
        payload: TransformUpdatePayload,
    ) -> Result<TransformSessionSnapshot, String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine
                .send_command(EngineCommand::TransformUpdate { payload, reply: tx });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| "Timed out waiting for TransformUpdate".to_string())?
    }

    pub fn transform_switch_mode(
        next_mode: TransformMode,
    ) -> Result<TransformSessionSnapshot, String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine.send_command(EngineCommand::TransformSwitchMode {
                next_mode,
                reply: tx,
            });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(15))
            .map_err(|_| "Timed out waiting for TransformSwitchMode".to_string())?
    }

    pub fn transform_commit() -> Result<TransformCommitResult, String> {
        let rx = {
            let guard = RUNTIME
                .lock()
                .map_err(|_| "Native engine runtime lock poisoned".to_string())?;
            let Some(rt) = guard.as_ref() else {
                return Err("Native DX12 engine is not active".to_string());
            };
            let (tx, rx) = crossbeam_channel::bounded(1);
            rt.engine
                .send_command(EngineCommand::TransformCommit { reply: tx });
            rx
        };
        rx.recv_timeout(std::time::Duration::from_secs(20))
            .map_err(|_| "Timed out waiting for TransformCommit".to_string())?
    }

    pub fn transform_cancel() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::TransformCancel);
            }
        }
    }

    pub fn set_tool_preview_rgba8(
        rect: RectI32,
        rgba: Vec<u8>,
        opacity: f32,
        replaced_layer_id: Option<String>,
    ) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::SetToolPreviewRgba8 {
                    rect,
                    rgba,
                    opacity,
                    replaced_layer_id,
                });
            }
        }
    }

    pub fn clear_tool_preview() {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::ClearToolPreview);
            }
        }
    }

    pub fn remote_stroke_start(params: RemoteStrokeStartParams) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::RemoteStrokeStart(params));
            }
        }
    }

    pub fn remote_stroke_chunk(
        peer_id: String,
        stroke_id: String,
        points: Vec<RemoteStrokePoint>,
    ) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::RemoteStrokeChunk {
                    peer_id,
                    stroke_id,
                    points,
                });
            }
        }
    }

    pub fn remote_stroke_finish(peer_id: String, stroke_id: String, expected_tiles: u32) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::RemoteStrokeFinish {
                    peer_id,
                    stroke_id,
                    expected_tiles,
                });
            }
        }
    }

    pub fn remote_stroke_dispose(peer_id: String, stroke_id: String) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine.send_command(EngineCommand::RemoteStrokeDispose {
                    peer_id,
                    stroke_id,
                });
            }
        }
    }

    pub fn remote_peer_dispose(peer_id: String) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::RemotePeerDispose { peer_id });
            }
        }
    }

    pub fn remote_notify_tile_delta(layer_id: String) {
        if let Ok(guard) = RUNTIME.lock() {
            if let Some(rt) = guard.as_ref() {
                rt.engine
                    .send_command(EngineCommand::RemoteNotifyTileDelta { layer_id });
            }
        }
    }
