package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"

	"github.com/labtether/labtether/internal/apiv2"
)

func TestHandleV2Webhooks_Create(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	handler := s.handleV2Webhooks

	body := `{"name":"my-webhook","url":"https://example.com/hook","secret":"super-secret","events":["asset.online","asset.offline"]}`
	req := httptest.NewRequest(http.MethodPost, "/api/v2/webhooks", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)
	rec := httptest.NewRecorder()
	handler(rec, req)

	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201, got %d: %s", rec.Code, rec.Body.String())
	}

	var resp map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	data, ok := resp["data"].(map[string]any)
	if !ok {
		t.Fatal("expected data object in response")
	}
	if data["id"] == nil || data["id"] == "" {
		t.Error("expected non-empty id in response")
	}
	if data["name"] != "my-webhook" {
		t.Errorf("expected name 'my-webhook', got %v", data["name"])
	}
	if data["url"] != "https://example.com/hook" {
		t.Errorf("expected url 'https://example.com/hook', got %v", data["url"])
	}

	id, _ := data["id"].(string)
	stored, ok, err := s.webhookStore.GetWebhook(req.Context(), id)
	if err != nil {
		t.Fatalf("get stored webhook: %v", err)
	}
	if !ok {
		t.Fatalf("expected stored webhook %s", id)
	}
	if stored.Secret != "" {
		t.Fatalf("expected plaintext secret to be empty, got %q", stored.Secret)
	}
	if stored.SecretCiphertext == "" {
		t.Fatal("expected encrypted webhook secret to be persisted")
	}
	decrypted, err := s.secretsManager.DecryptString(stored.SecretCiphertext, stored.ID)
	if err != nil {
		t.Fatalf("decrypt secret: %v", err)
	}
	if decrypted != "super-secret" {
		t.Fatalf("expected decrypted secret %q, got %q", "super-secret", decrypted)
	}
}

func TestHandleV2Webhooks_PreservesSecretBytesAndOmitsEndpointFromAudit(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	secretValue := "  exact hmac bytes  "
	endpoint := "https://example.com/hooks/opaque-path-value"
	payload, err := json.Marshal(map[string]any{
		"name":   "byte-integrity",
		"url":    endpoint,
		"secret": secretValue,
		"events": []string{"alert.fired"},
	})
	if err != nil {
		t.Fatalf("marshal create payload: %v", err)
	}
	req := httptest.NewRequest(http.MethodPost, "/api/v2/webhooks", strings.NewReader(string(payload)))
	req.Header.Set("Content-Type", "application/json")
	req = req.WithContext(contextWithPrincipal(req.Context(), "admin", "admin"))
	rec := httptest.NewRecorder()
	s.handleV2Webhooks(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected 201, got %d: %s", rec.Code, rec.Body.String())
	}

	var response struct {
		Data struct {
			ID string `json:"id"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &response); err != nil {
		t.Fatalf("decode response: %v", err)
	}
	stored, ok, err := s.webhookStore.GetWebhook(req.Context(), response.Data.ID)
	if err != nil || !ok {
		t.Fatalf("load webhook: ok=%v err=%v", ok, err)
	}
	decrypted, err := s.secretsManager.DecryptString(stored.SecretCiphertext, stored.ID)
	if err != nil {
		t.Fatalf("decrypt webhook secret: %v", err)
	}
	if decrypted != secretValue {
		t.Fatalf("decrypted secret bytes changed: got %q", decrypted)
	}

	events, err := s.auditStore.List(20, 0)
	if err != nil {
		t.Fatalf("list audit events: %v", err)
	}
	encodedEvents, err := json.Marshal(events)
	if err != nil {
		t.Fatalf("marshal audit events: %v", err)
	}
	if strings.Contains(string(encodedEvents), endpoint) || strings.Contains(string(encodedEvents), secretValue) {
		t.Fatal("webhook audit event retained endpoint or HMAC secret material")
	}
}

func TestHandleV2Webhooks_Create_MissingName(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	handler := s.handleV2Webhooks

	body := `{"url":"https://example.com/hook","events":[]}`
	req := httptest.NewRequest(http.MethodPost, "/api/v2/webhooks", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)
	rec := httptest.NewRecorder()
	handler(rec, req)

	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2Webhooks_Create_MissingURL(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	handler := s.handleV2Webhooks

	body := `{"name":"my-webhook","events":[]}`
	req := httptest.NewRequest(http.MethodPost, "/api/v2/webhooks", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)
	rec := httptest.NewRecorder()
	handler(rec, req)

	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2Webhooks_List(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	handler := s.handleV2Webhooks

	req := httptest.NewRequest(http.MethodGet, "/api/v2/webhooks", nil)
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)
	rec := httptest.NewRecorder()
	handler(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", rec.Code, rec.Body.String())
	}

	var resp map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if resp["data"] == nil {
		t.Error("expected data field in list response")
	}
}

func TestHandleV2Webhooks_ScopeDenied(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	req := httptest.NewRequest("GET", "/api/v2/webhooks", nil)
	ctx := contextWithPrincipal(req.Context(), "apikey:k1", "operator")
	ctx = apiv2.ContextWithScopes(ctx, []string{"assets:read"}) // no webhooks scope
	req = req.WithContext(ctx)
	rec := httptest.NewRecorder()
	s.handleV2Webhooks(rec, req)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("expected 403, got %d", rec.Code)
	}
}

func TestHandleV2Webhooks_CreateInvalidURLScheme(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	body := `{"name":"bad-scheme","url":"ftp://evil.internal/hook","events":["alert.fired"]}`
	req := httptest.NewRequest("POST", "/api/v2/webhooks", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	ctx := contextWithPrincipal(req.Context(), "admin", "admin")
	req = req.WithContext(ctx)
	rec := httptest.NewRecorder()
	s.handleV2Webhooks(rec, req)
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for ftp:// URL, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2WebhookActions_Delete(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)

	// Create one first.
	createBody := `{"name":"to-delete","url":"https://example.com/hook","events":[]}`
	createReq := httptest.NewRequest(http.MethodPost, "/api/v2/webhooks", strings.NewReader(createBody))
	createReq.Header.Set("Content-Type", "application/json")
	ctx := contextWithPrincipal(createReq.Context(), "admin", "admin")
	createReq = createReq.WithContext(ctx)
	createRec := httptest.NewRecorder()
	s.handleV2Webhooks(createRec, createReq)

	if createRec.Code != http.StatusCreated {
		t.Fatalf("setup: expected 201, got %d: %s", createRec.Code, createRec.Body.String())
	}

	var createResp map[string]any
	if err := json.Unmarshal(createRec.Body.Bytes(), &createResp); err != nil {
		t.Fatalf("setup: unmarshal: %v", err)
	}
	id := createResp["data"].(map[string]any)["id"].(string)

	// Now delete it.
	delReq := httptest.NewRequest(http.MethodDelete, "/api/v2/webhooks/"+id, nil)
	delReq.URL.Path = "/api/v2/webhooks/" + id
	delReq = delReq.WithContext(contextWithPrincipal(delReq.Context(), "admin", "admin"))
	delRec := httptest.NewRecorder()
	s.handleV2WebhookActions(delRec, delReq)

	if delRec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", delRec.Code, delRec.Body.String())
	}

	var delResp map[string]any
	if err := json.Unmarshal(delRec.Body.Bytes(), &delResp); err != nil {
		t.Fatalf("delete unmarshal: %v", err)
	}
	delData, ok := delResp["data"].(map[string]any)
	if !ok {
		t.Fatalf("expected data object in delete response, got %v", delResp["data"])
	}
	if delData["status"] != "deleted" {
		t.Errorf("expected status 'deleted', got %v", delData["status"])
	}
}

func TestHandleV2WebhookActions_UpdateMissingReturnsNotFound(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)

	req := httptest.NewRequest(http.MethodPatch, "/api/v2/webhooks/wh_missing", strings.NewReader(`{"name":"new-name"}`))
	req.Header.Set("Content-Type", "application/json")
	req = req.WithContext(contextWithPrincipal(req.Context(), "admin", "admin"))
	rec := httptest.NewRecorder()
	s.handleV2WebhookActions(rec, req)

	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2WebhookActions_DeleteMissingReturnsNotFound(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)

	req := httptest.NewRequest(http.MethodDelete, "/api/v2/webhooks/wh_missing", nil)
	req = req.WithContext(contextWithPrincipal(req.Context(), "admin", "admin"))
	rec := httptest.NewRecorder()
	s.handleV2WebhookActions(rec, req)

	if rec.Code != http.StatusNotFound {
		t.Fatalf("expected 404, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2WebhookActions_PatchRejectsTooManyEvents(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	webhookID := createWebhookForTest(t, s, `{"name":"limit-test","url":"https://example.com/hook","events":[]}`)

	events := make([]string, 0, 65)
	for i := 0; i < 65; i++ {
		events = append(events, "event."+strconv.Itoa(i))
	}
	payload, err := json.Marshal(map[string]any{"events": events})
	if err != nil {
		t.Fatalf("marshal payload: %v", err)
	}

	req := httptest.NewRequest(http.MethodPatch, "/api/v2/webhooks/"+webhookID, strings.NewReader(string(payload)))
	req.Header.Set("Content-Type", "application/json")
	req = req.WithContext(contextWithPrincipal(req.Context(), "admin", "admin"))
	rec := httptest.NewRecorder()
	s.handleV2WebhookActions(rec, req)

	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestHandleV2WebhookActions_PutUpdatesSecretAndReturnsWebhook(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	webhookID := createWebhookForTest(t, s, `{"name":"rotate","url":"https://example.com/hook","events":["asset.online"]}`)

	req := httptest.NewRequest(http.MethodPut, "/api/v2/webhooks/"+webhookID, strings.NewReader(`{"name":"rotate-2","secret":"next-secret","events":["asset.offline","asset.offline"],"enabled":false}`))
	req.Header.Set("Content-Type", "application/json")
	req = req.WithContext(contextWithPrincipal(req.Context(), "admin", "admin"))
	rec := httptest.NewRecorder()
	s.handleV2WebhookActions(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", rec.Code, rec.Body.String())
	}

	var resp map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
		t.Fatalf("unmarshal update response: %v", err)
	}
	data := resp["data"].(map[string]any)
	if data["name"] != "rotate-2" {
		t.Fatalf("expected updated name, got %v", data["name"])
	}
	if data["enabled"] != false {
		t.Fatalf("expected enabled=false, got %v", data["enabled"])
	}

	stored, ok, err := s.webhookStore.GetWebhook(req.Context(), webhookID)
	if err != nil {
		t.Fatalf("get stored webhook: %v", err)
	}
	if !ok {
		t.Fatalf("expected stored webhook %s", webhookID)
	}
	if len(stored.Events) != 1 || stored.Events[0] != "asset.offline" {
		t.Fatalf("expected deduped events, got %#v", stored.Events)
	}
	decrypted, err := s.secretsManager.DecryptString(stored.SecretCiphertext, stored.ID)
	if err != nil {
		t.Fatalf("decrypt updated secret: %v", err)
	}
	if decrypted != "next-secret" {
		t.Fatalf("expected rotated secret, got %q", decrypted)
	}
}

func createWebhookForTest(t *testing.T, s *apiServer, body string) string {
	t.Helper()
	req := httptest.NewRequest(http.MethodPost, "/api/v2/webhooks", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	req = req.WithContext(contextWithPrincipal(req.Context(), "admin", "admin"))
	rec := httptest.NewRecorder()
	s.handleV2Webhooks(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("expected webhook create to succeed, got %d: %s", rec.Code, rec.Body.String())
	}

	var resp map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
		t.Fatalf("unmarshal create response: %v", err)
	}
	return resp["data"].(map[string]any)["id"].(string)
}
