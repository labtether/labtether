package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/labtether/labtether/internal/apiv2"
	"github.com/labtether/labtether/internal/assets"
)

func TestHandleV2Assets_List(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	_, err := s.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "srv1", Name: "Server 1", Status: "online", Platform: "linux",
		Source: "agent", Type: "host",
	})
	if err != nil {
		t.Fatalf("failed to create test asset: %v", err)
	}

	req := httptest.NewRequest("GET", "/api/v2/assets", nil)
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2Assets(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", rec.Code, rec.Body.String())
	}
	var resp map[string]any
	json.Unmarshal(rec.Body.Bytes(), &resp)
	if resp["data"] == nil {
		t.Error("response should have data")
	}
	if resp["request_id"] == nil {
		t.Error("response should have request_id")
	}
}

func TestHandleV2Assets_Get(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	_, err := s.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "srv1", Name: "Server 1", Status: "online", Platform: "linux",
		Source: "agent", Type: "host",
	})
	if err != nil {
		t.Fatalf("failed to create test asset: %v", err)
	}

	req := httptest.NewRequest("GET", "/api/v2/assets/srv1", nil)
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2AssetActions(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2Assets_NotFound(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)

	req := httptest.NewRequest("GET", "/api/v2/assets/nonexistent", nil)
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2AssetActions(rec, req)

	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404, got %d", rec.Code)
	}
}

func TestHandleV2Assets_ScopeDenied(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)

	req := httptest.NewRequest("GET", "/api/v2/assets", nil)
	ctx := contextWithPrincipal(req.Context(), "apikey:k1", "operator")
	ctx = apiv2.ContextWithScopes(ctx, []string{"docker:read"}) // no assets:read
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2Assets(rec, req)

	if rec.Code != http.StatusForbidden {
		t.Fatalf("expected 403, got %d", rec.Code)
	}
}

func TestHandleV2Assets_AssetDenied(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	_, err := s.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "srv1", Name: "Server 1", Status: "online", Platform: "linux",
		Source: "agent", Type: "host",
	})
	if err != nil {
		t.Fatalf("failed to create test asset: %v", err)
	}

	req := httptest.NewRequest("GET", "/api/v2/assets/srv1", nil)
	ctx := contextWithPrincipal(req.Context(), "apikey:k1", "operator")
	ctx = apiv2.ContextWithScopes(ctx, []string{"assets:read"})
	ctx = apiv2.ContextWithAllowedAssets(ctx, []string{"other-server"}) // srv1 not allowed
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2AssetActions(rec, req)

	if rec.Code != http.StatusForbidden {
		t.Fatalf("expected 403, got %d", rec.Code)
	}
}

func TestHandleV2Assets_Create(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	s.broadcaster = newEventBroadcaster()
	s.webhookEventCh = make(chan webhookDispatchEvent, 1)
	s.broadcaster.SetOnEvent(s.enqueueWebhookEvent)

	body := `{"name":"pi4","ip":"192.168.1.50","platform":"linux"}`
	req := httptest.NewRequest("POST", "/api/v2/assets", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2Assets(rec, req)

	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201, got %d: %s", rec.Code, rec.Body.String())
	}
	assertQueuedWebhookEvent(t, s.webhookEventCh, "asset.created")
}

func TestHandleV2Assets_Delete(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	s.broadcaster = newEventBroadcaster()
	s.webhookEventCh = make(chan webhookDispatchEvent, 1)
	s.broadcaster.SetOnEvent(s.enqueueWebhookEvent)
	_, err := s.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "todelete", Name: "Delete Me", Status: "offline", Platform: "linux",
		Source: "manual", Type: "host",
	})
	if err != nil {
		t.Fatalf("failed to create test asset: %v", err)
	}

	req := httptest.NewRequest("DELETE", "/api/v2/assets/todelete", nil)
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2AssetActions(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", rec.Code, rec.Body.String())
	}
	assertQueuedWebhookEvent(t, s.webhookEventCh, "asset.deleted")
}

func TestHandleV2Assets_UpdatePublishesAdvertisedWebhookEvent(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	s.broadcaster = newEventBroadcaster()
	s.webhookEventCh = make(chan webhookDispatchEvent, 1)
	s.broadcaster.SetOnEvent(s.enqueueWebhookEvent)
	if _, err := s.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "toupdate", Name: "Before", Status: "offline", Platform: "linux",
		Source: "manual", Type: "host",
	}); err != nil {
		t.Fatalf("create asset: %v", err)
	}

	req := httptest.NewRequest(http.MethodPatch, "/api/v2/assets/toupdate", strings.NewReader(`{"name":"After"}`))
	req.Header.Set("Content-Type", "application/json")
	req = req.WithContext(contextWithPrincipal(req.Context(), "admin", "admin"))
	rec := httptest.NewRecorder()
	s.handleV2AssetActions(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", rec.Code, rec.Body.String())
	}
	assertQueuedWebhookEvent(t, s.webhookEventCh, "asset.updated")
}

func TestV1AndV2AssetUpdatesShareRateLimit(t *testing.T) {
	t.Parallel()
	sut := newTestAPIServer(t)
	const sharedAssetUpdateLimit = 240
	if _, err := sut.assetStore.UpsertAssetHeartbeat(assets.HeartbeatRequest{
		AssetID: "rate-update", Name: "Before", Status: "offline", Platform: "linux",
		Source: "manual", Type: "host",
	}); err != nil {
		t.Fatalf("create asset: %v", err)
	}

	for index := 0; index < sharedAssetUpdateLimit; index++ {
		path := "/assets/rate-update"
		handler := func(w http.ResponseWriter, r *http.Request) { sut.ensureResourcesDeps().HandleAssetActions(w, r) }
		if index%2 == 1 {
			path = "/api/v2/assets/rate-update"
			handler = sut.handleV2AssetActions
		}
		req := httptest.NewRequest(http.MethodPatch, path, strings.NewReader(`{}`))
		rec := httptest.NewRecorder()
		handler(rec, req)
		if rec.Code == http.StatusTooManyRequests {
			t.Fatalf("request %d was limited before shared budget was exhausted", index+1)
		}
	}

	req := httptest.NewRequest(http.MethodPatch, "/api/v2/assets/rate-update", strings.NewReader(`{}`))
	rec := httptest.NewRecorder()
	sut.handleV2AssetActions(rec, req)
	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("status = %d, want 429 after shared asset-update budget; body=%s", rec.Code, rec.Body.String())
	}
}

func assertQueuedWebhookEvent(t *testing.T, events <-chan webhookDispatchEvent, expected string) {
	t.Helper()
	select {
	case event := <-events:
		if event.EventType != expected {
			t.Fatalf("event type = %q, want %q", event.EventType, expected)
		}
		if event.ID == "" || len(event.Data) == 0 {
			t.Fatalf("event is missing bounded id/data: %#v", event)
		}
	default:
		t.Fatalf("expected queued webhook event %q", expected)
	}
}

func TestHandleV2Assets_UpdateMissingAssetReturnsNotFound(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)

	req := httptest.NewRequest("PATCH", "/api/v2/assets/missing", strings.NewReader(`{"name":"Renamed"}`))
	req.Header.Set("Content-Type", "application/json")
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2AssetActions(rec, req)

	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2Assets_DeleteMissingAssetReturnsNotFound(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)

	req := httptest.NewRequest("DELETE", "/api/v2/assets/missing", nil)
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)

	rec := httptest.NewRecorder()
	s.handleV2AssetActions(rec, req)

	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404, got %d: %s", rec.Code, rec.Body.String())
	}
}
