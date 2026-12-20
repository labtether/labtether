package main

import (
	"bytes"
	"encoding/json"
	"github.com/labtether/labtether/internal/agentmgr"
	"github.com/labtether/labtether/internal/apiv2"
	"github.com/labtether/labtether/internal/assets"
	"github.com/labtether/labtether/internal/credentials"
	desktoppkg "github.com/labtether/labtether/internal/hubapi/desktop"
	"github.com/labtether/labtether/internal/policy"
	"github.com/labtether/labtether/internal/terminal"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestHandleDesktopSessionsRejectsUnknownAssetTarget(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)

	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(`{"target":"unknown-node"}`))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)

	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for unknown desktop target, got %d: %s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Body.String(), "managed asset") {
		t.Fatalf("expected managed-asset validation error, got %s", rec.Body.String())
	}
}

func TestHandleDesktopSessionsAcceptsManagedAssetTarget(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "desktop-node-01",
		Type:    "node",
		Name:    "Desktop Node",
		Source:  "manual",
		Status:  "online",
	}); err != nil {
		t.Fatalf("failed to seed asset: %v", err)
	}

	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(`{"target":"desktop-node-01"}`))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)

	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201 for managed asset target, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleDesktopSessionsDesktopCredentialRequiresScopeForAPIKey(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	const assetID = "desktop-node-saved-credential"
	if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: assetID,
		Type:    "node",
		Name:    "Desktop Node Saved Credential",
		Source:  "manual",
		Status:  "online",
	}); err != nil {
		t.Fatalf("failed to seed asset: %v", err)
	}
	if _, err := sut.credentialStore.SaveDesktopConfig(credentials.AssetDesktopConfig{
		AssetID:             assetID,
		CredentialProfileID: "cred-desktop-saved",
	}); err != nil {
		t.Fatalf("failed to seed desktop credential binding: %v", err)
	}

	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(`{"target":"`+assetID+`","protocol":"rdp"}`))
	req = req.WithContext(apiv2.ContextWithScopes(req.Context(), []string{"assets:control"}))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("saved desktop credential scope status=%d body=%s", rec.Code, rec.Body.String())
	}
	sessions, err := sut.terminalStore.ListSessions()
	if err != nil {
		t.Fatalf("list sessions: %v", err)
	}
	if len(sessions) != 0 {
		t.Fatal("unauthorized saved desktop credential request created a session")
	}
}

func TestHandleDesktopSessionsCreatesCanonicalDirectSessionWithoutPersistingCredentials(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	secret := "synthetic-direct-rdp-secret"
	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(
		`{"protocol":"rdp","direct_target":{"host":"192.0.2.50","port":3389,"username":"qa-user","password":"`+secret+`"}}`,
	))
	req = req.WithContext(contextWithPrincipal(req.Context(), "actor-direct", "admin"))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("direct create status=%d body=%s", rec.Code, rec.Body.String())
	}
	if strings.Contains(rec.Body.String(), secret) || strings.Contains(rec.Body.String(), "qa-user") {
		t.Fatalf("direct session response exposed ephemeral credentials: %s", rec.Body.String())
	}
	var created terminal.Session
	if err := json.Unmarshal(rec.Body.Bytes(), &created); err != nil {
		t.Fatalf("decode direct session: %v", err)
	}
	if created.Target != "192.0.2.50:3389" || created.ActorID != "actor-direct" {
		t.Fatalf("unexpected direct session identity: %+v", created)
	}
	opts := sut.ensureDesktopDeps().GetDesktopSessionOptions(created.ID)
	if !opts.Direct || opts.DirectHost != "192.0.2.50" || opts.DirectPort != 3389 ||
		opts.DirectUsername != "qa-user" || opts.DirectPassword != secret {
		t.Fatalf("direct session options mismatch: %+v", opts)
	}
}

func TestHandleDesktopSessionsDirectCredentialsRequireScopeForAPIKey(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(
		`{"protocol":"rdp","direct_target":{"host":"192.0.2.51","port":3389,"password":"secret"}}`,
	))
	req = req.WithContext(apiv2.ContextWithScopes(req.Context(), []string{"assets:control"}))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("direct credential scope status=%d body=%s", rec.Code, rec.Body.String())
	}
	sessions, err := sut.terminalStore.ListSessions()
	if err != nil {
		t.Fatalf("list sessions: %v", err)
	}
	if len(sessions) != 0 {
		t.Fatal("unauthorized direct credential request created a session")
	}
}

func TestHandleDesktopSessionsRejectsAssetRestrictedDirectTarget(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(
		`{"protocol":"vnc","direct_target":{"host":"192.0.2.52","port":5900}}`,
	))
	req = req.WithContext(apiv2.ContextWithAllowedAssets(req.Context(), []string{"asset-1"}))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("asset-restricted direct status=%d body=%s", rec.Code, rec.Body.String())
	}
}

func TestHandleDesktopSessionsRejectsInvalidOptionsBeforeCreatingSession(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name string
		body string
	}{
		{name: "unknown protocol", body: `{"target":"desktop-node-options","protocol":"telnet"}`},
		{name: "unknown quality", body: `{"target":"desktop-node-options","quality":"ultra"}`},
		{name: "control in display", body: `{"target":"desktop-node-options","display":"main\nsecondary"}`},
		{name: "oversized display", body: `{"target":"desktop-node-options","display":"` + strings.Repeat("d", 257) + `"}`},
		{name: "direct recording", body: `{"protocol":"rdp","record":true,"direct_target":{"host":"192.0.2.53","port":3389}}`},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			sut := newTestAPIServer(t)
			if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
				AssetID: "desktop-node-options",
				Type:    "node",
				Name:    "Desktop Node Options",
				Source:  "manual",
				Status:  "online",
			}); err != nil {
				t.Fatalf("failed to seed asset: %v", err)
			}

			req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(tc.body))
			req = req.WithContext(apiv2.ContextWithUserID(req.Context(), "actor-options"))
			rec := httptest.NewRecorder()
			sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)
			if rec.Code != http.StatusBadRequest {
				t.Fatalf("expected 400, got %d: %s", rec.Code, rec.Body.String())
			}
		})
	}
}

func TestHandleDesktopSessionsAppliesInteractivePolicy(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	cfg := policy.DefaultEvaluatorConfig()
	cfg.InteractiveEnabled = false
	sut.policyState = newPolicyRuntimeState(cfg)
	if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "desktop-node-policy",
		Type:    "node",
		Name:    "Desktop Node Policy",
		Source:  "manual",
		Status:  "online",
	}); err != nil {
		t.Fatalf("failed to seed asset: %v", err)
	}

	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(`{"target":"desktop-node-policy"}`))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(rec, req)

	if rec.Code != http.StatusForbidden {
		t.Fatalf("expected 403 when interactive mode is disabled, got %d: %s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Body.String(), "interactive mode disabled") {
		t.Fatalf("expected interactive policy denial, got %s", rec.Body.String())
	}
}

func TestHandleDesktopStreamTicketIssuesAgentVNCPasswordWithoutQueryLeak(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	sut.agentMgr = agentmgr.NewManager()
	sut.agentMgr.Register(&agentmgr.AgentConn{AssetID: "desktop-node-01"})
	sut.resetDesktopDepsForTest() // reset cached deps to pick up new agentMgr
	sut.ensureDesktopDeps().SetDesktopSessionOptions("sess-vnc-auth", desktoppkg.DesktopSessionOptions{
		Protocol: "vnc",
		Quality:  "medium",
	})

	req := httptest.NewRequest(http.MethodPost, "/desktop/sessions/sess-vnc-auth/stream-ticket", nil)
	req = req.WithContext(contextWithPrincipal(req.Context(), "usr-desktop-ticket", "admin"))
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopStreamTicket(rec, req, terminal.Session{
		ID:     "sess-vnc-auth",
		Target: "desktop-node-01",
		Mode:   "desktop",
	})

	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201 for desktop stream ticket, got %d: %s", rec.Code, rec.Body.String())
	}

	var payload struct {
		StreamPath      string `json:"stream_path"`
		AudioStreamPath string `json:"audio_stream_path"`
		VNCPassword     string `json:"vnc_password"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &payload); err != nil {
		t.Fatalf("decode stream ticket payload: %v", err)
	}
	if strings.TrimSpace(payload.VNCPassword) == "" {
		t.Fatal("expected vnc_password for agent-backed VNC stream")
	}
	if strings.Contains(payload.StreamPath, payload.VNCPassword) {
		t.Fatal("stream_path must not include vnc_password")
	}
	if !strings.Contains(payload.AudioStreamPath, "/desktop/sessions/sess-vnc-auth/audio") {
		t.Fatalf("expected audio_stream_path for agent-backed VNC stream, got %q", payload.AudioStreamPath)
	}
	if strings.Contains(payload.AudioStreamPath, payload.VNCPassword) {
		t.Fatal("audio_stream_path must not include vnc_password")
	}

	opts := sut.ensureDesktopDeps().GetDesktopSessionOptions("sess-vnc-auth")
	if opts.VNCPassword != payload.VNCPassword {
		t.Fatalf("expected stored VNC password to match response password, got %q != %q", opts.VNCPassword, payload.VNCPassword)
	}
}

func TestHandleDesktopSessionActionsRejectCrossActorAccess(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "desktop-node-authz",
		Type:    "node",
		Name:    "Desktop Node Authz",
		Source:  "manual",
		Status:  "online",
	}); err != nil {
		t.Fatalf("failed to seed asset: %v", err)
	}

	createReq := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(`{"target":"desktop-node-authz"}`))
	createReq = createReq.WithContext(apiv2.ContextWithUserID(createReq.Context(), "actor-a"))
	createRec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(createRec, createReq)
	if createRec.Code != http.StatusCreated {
		t.Fatalf("expected 201 creating desktop session, got %d: %s", createRec.Code, createRec.Body.String())
	}

	var created struct {
		ID string `json:"id"`
	}
	if err := json.Unmarshal(createRec.Body.Bytes(), &created); err != nil {
		t.Fatalf("decode create desktop session: %v", err)
	}
	if strings.TrimSpace(created.ID) == "" {
		t.Fatal("expected desktop session id")
	}

	getReq := httptest.NewRequest(http.MethodGet, "/desktop/sessions/"+created.ID, nil)
	getReq = getReq.WithContext(apiv2.ContextWithUserID(getReq.Context(), "actor-b"))
	getRec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessionActions(getRec, getReq)

	if getRec.Code != http.StatusForbidden {
		t.Fatalf("expected 403 for cross-actor desktop session access, got %d", getRec.Code)
	}
}

func TestHandleDesktopSessionActionsRejectNonDesktopSessionID(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	terminalSessionID := mustCreateSession(t, sut)

	req := httptest.NewRequest(http.MethodGet, "/desktop/sessions/"+terminalSessionID, nil)
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessionActions(rec, req)

	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404 for non-desktop session ID, got %d", rec.Code)
	}
}

func TestHandleDesktopSessionActionsDeleteCleansUpSessionState(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "desktop-node-cleanup",
		Type:    "node",
		Name:    "Desktop Node Cleanup",
		Source:  "manual",
		Status:  "online",
	}); err != nil {
		t.Fatalf("failed to seed asset: %v", err)
	}

	createReq := httptest.NewRequest(http.MethodPost, "/desktop/sessions", bytes.NewBufferString(`{"target":"desktop-node-cleanup","protocol":"vnc"}`))
	createReq = createReq.WithContext(apiv2.ContextWithUserID(createReq.Context(), "actor-a"))
	createRec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessions(createRec, createReq)
	if createRec.Code != http.StatusCreated {
		t.Fatalf("expected 201 creating desktop session, got %d: %s", createRec.Code, createRec.Body.String())
	}

	var created struct {
		ID string `json:"id"`
	}
	if err := json.Unmarshal(createRec.Body.Bytes(), &created); err != nil {
		t.Fatalf("decode create desktop session: %v", err)
	}
	if strings.TrimSpace(created.ID) == "" {
		t.Fatal("expected desktop session id")
	}

	sut.ensureDesktopDeps().SetDesktopSPICEProxyTarget(created.ID, desktoppkg.DesktopSPICEProxyTarget{
		Host:     "spice.local",
		TLSPort:  61000,
		Password: "secret",
	})
	desktopBridge := &desktoppkg.DesktopBridge{
		OutputCh:  make(chan []byte, 1),
		ClosedCh:  make(chan struct{}),
		SessionID: created.ID,
		Target:    "desktop-node-cleanup",
	}
	webrtcBridge := &desktoppkg.WebRTCSignalingBridge{
		ExpectedAgentID: "desktop-node-cleanup",
		ClosedCh:        make(chan struct{}),
	}
	sut.desktopBridges.Store(created.ID, desktopBridge)
	sut.webrtcBridges.Store(created.ID, webrtcBridge)

	deleteReq := httptest.NewRequest(http.MethodDelete, "/desktop/sessions/"+created.ID, nil)
	deleteReq = deleteReq.WithContext(apiv2.ContextWithUserID(deleteReq.Context(), "actor-a"))
	deleteRec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopSessionActions(deleteRec, deleteReq)

	if deleteRec.Code != http.StatusNoContent {
		t.Fatalf("expected 204 deleting desktop session, got %d: %s", deleteRec.Code, deleteRec.Body.String())
	}
	if _, ok, err := sut.terminalStore.GetSession(created.ID); err != nil {
		t.Fatalf("get session after delete: %v", err)
	} else if ok {
		t.Fatal("expected desktop session to be removed from store")
	}
	if opts := sut.ensureDesktopDeps().GetDesktopSessionOptions(created.ID); opts != (desktoppkg.DesktopSessionOptions{}) {
		t.Fatalf("expected desktop session options to be cleared, got %+v", opts)
	}
	if _, ok := sut.ensureDesktopDeps().TakeDesktopSPICEProxyTarget(created.ID); ok {
		t.Fatal("expected desktop SPICE proxy target to be cleared")
	}
	if _, ok := sut.desktopBridges.Load(created.ID); ok {
		t.Fatal("expected desktop bridge to be removed")
	}
	if _, ok := sut.webrtcBridges.Load(created.ID); ok {
		t.Fatal("expected webrtc bridge to be removed")
	}
	select {
	case <-desktopBridge.ClosedCh:
	default:
		t.Fatal("expected desktop bridge to be closed")
	}
	select {
	case <-webrtcBridge.ClosedCh:
	default:
		t.Fatal("expected webrtc bridge to be closed")
	}
}

func TestHandleDesktopStreamKeepsSessionOptionsForReconnect(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	sut.ensureDesktopDeps().SetDesktopSessionOptions("sess-reconnect", desktoppkg.DesktopSessionOptions{
		Protocol: "vnc",
		Quality:  "high",
		Display:  "Display 2",
		Record:   true,
	})

	req := httptest.NewRequest(http.MethodGet, "/desktop/sessions/sess-reconnect/stream", nil)
	rec := httptest.NewRecorder()
	sut.ensureDesktopDeps().HandleDesktopStream(rec, req, terminal.Session{
		ID:     "sess-reconnect",
		Target: "desktop-node-01",
		Mode:   "desktop",
	})

	if rec.Code != http.StatusConflict {
		t.Fatalf("expected the no-route answer (409), got %d: %s", rec.Code, rec.Body.String())
	}

	opts := sut.ensureDesktopDeps().GetDesktopSessionOptions("sess-reconnect")
	if opts.Protocol != "vnc" || opts.Quality != "high" || opts.Display != "Display 2" || !opts.Record {
		t.Fatalf("expected session options to survive failed stream attempt, got %+v", opts)
	}
}
