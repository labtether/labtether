package main

import (
	"context"
	"crypto/tls"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/labtether/labtether/internal/apikeys"
	"github.com/labtether/labtether/internal/apiv2"
	"github.com/labtether/labtether/internal/auth"
)

func TestScopesFromContext(t *testing.T) {
	t.Parallel()
	ctx := apiv2.ContextWithScopes(context.Background(), []string{"assets:read", "files:*"})
	scopes := apiv2.ScopesFromContext(ctx)
	if len(scopes) != 2 {
		t.Errorf("expected 2 scopes, got %d", len(scopes))
	}
}

func TestAllowedAssetsFromContext(t *testing.T) {
	t.Parallel()
	ctx := apiv2.ContextWithAllowedAssets(context.Background(), []string{"server1"})
	assets := apiv2.AllowedAssetsFromContext(ctx)
	if len(assets) != 1 || assets[0] != "server1" {
		t.Errorf("expected [server1], got %v", assets)
	}

	ctx2 := apiv2.ContextWithAllowedAssets(context.Background(), nil)
	if apiv2.AllowedAssetsFromContext(ctx2) != nil {
		t.Error("nil allowed_assets should return nil")
	}
}

func TestAPIKeyIDFromContext(t *testing.T) {
	t.Parallel()
	ctx := apiv2.ContextWithAPIKeyID(context.Background(), "key_abc123")
	if apiv2.APIKeyIDFromContext(ctx) != "key_abc123" {
		t.Error("should return stored key ID")
	}
}

func TestWithAuth_NoAuth_Unauthorized(t *testing.T) {
	t.Parallel()
	s := &apiServer{}
	handler := s.withAuth(func(w http.ResponseWriter, r *http.Request) {
		w.Write([]byte("ok"))
	})

	req := httptest.NewRequest("GET", "/test", nil)
	rec := httptest.NewRecorder()
	handler(rec, req)
	if rec.Code != http.StatusUnauthorized {
		t.Errorf("expected 401 without auth, got %d", rec.Code)
	}
}

func TestWithAuth_APIKey_RejectPlainHTTP(t *testing.T) {
	t.Parallel()
	s := &apiServer{tlsState: TLSState{Enabled: false}}
	handler := s.withAuth(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusOK)
	})

	req := httptest.NewRequest("GET", "http://hub.local/test", nil)
	req.Header.Set("Authorization", "Bearer lt_test_fakesecret12345")
	rec := httptest.NewRecorder()
	handler(rec, req)

	if rec.Code == http.StatusOK {
		t.Error("API key auth on plain HTTP should not succeed")
	}
}

func TestWithAuth_APIKey_InvalidKey_Returns401(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	handler := s.withAuth(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusOK)
	})

	req := httptest.NewRequest("GET", "/test", nil)
	req.Header.Set("Authorization", "Bearer lt_fake_notarealkey123456")
	// Simulate TLS so TLS check passes
	req.TLS = &tls.ConnectionState{}
	rec := httptest.NewRecorder()
	handler(rec, req)

	if rec.Code != http.StatusUnauthorized {
		t.Errorf("expected 401 for invalid API key, got %d: %s", rec.Code, rec.Body.String())
	}
}

func TestWithAuthAPIKeyRejectsInvalidPersistedScopes(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name   string
		scopes []string
	}{
		{name: "nil", scopes: nil},
		{name: "empty", scopes: []string{}},
		{name: "unknown", scopes: []string{"unknown:read"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s := newTestAPIServer(t)
			generated, err := apikeys.GenerateKey()
			if err != nil {
				t.Fatalf("generate key: %v", err)
			}
			if err := s.apiKeyStore.CreateAPIKey(context.Background(), apikeys.APIKey{
				ID:         "key_invalid_scopes_" + tc.name,
				Name:       "malformed persisted key",
				Prefix:     generated.Prefix,
				SecretHash: generated.Hash,
				Role:       auth.RoleOperator,
				Scopes:     tc.scopes,
				CreatedAt:  time.Now().UTC(),
			}); err != nil {
				t.Fatalf("seed malformed API key: %v", err)
			}

			called := false
			handler := s.withAuth(func(w http.ResponseWriter, _ *http.Request) {
				called = true
				w.WriteHeader(http.StatusOK)
			})
			req := httptest.NewRequest(http.MethodGet, "/test", nil)
			req.TLS = &tls.ConnectionState{}
			req.Header.Set("Authorization", "Bearer "+generated.Raw)
			rec := httptest.NewRecorder()
			handler(rec, req)

			if rec.Code != http.StatusUnauthorized {
				t.Fatalf("expected 401 for invalid persisted scopes, got %d: %s", rec.Code, rec.Body.String())
			}
			if called {
				t.Fatal("invalid persisted API key reached protected handler")
			}
		})
	}
}

func TestWithAuth_APIKey_StoreNil_Returns503(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	s.apiKeyStore = nil // simulate unconfigured store
	handler := s.withAuth(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusOK)
	})

	req := httptest.NewRequest("GET", "/test", nil)
	req.Header.Set("Authorization", "Bearer lt_fake_notarealkey123456")
	req.TLS = &tls.ConnectionState{}
	rec := httptest.NewRecorder()
	handler(rec, req)

	if rec.Code != http.StatusServiceUnavailable {
		t.Errorf("expected 503 for nil store, got %d: %s", rec.Code, rec.Body.String())
	}
}

// A key must not outlive or outrank the user who made it: deleting the
// creator stops the key, and demoting the creator caps the key's role.
func TestWithAuthAPIKeyFollowsCreatorAccount(t *testing.T) {
	t.Parallel()
	s := newTestAPIServer(t)
	creator, err := s.authStore.CreateUserWithRole("key-creator", "unused", auth.RoleAdmin, "local", "")
	if err != nil {
		t.Fatalf("create creator: %v", err)
	}
	generated, err := apikeys.GenerateKey()
	if err != nil {
		t.Fatalf("generate key: %v", err)
	}
	if err := s.apiKeyStore.CreateAPIKey(context.Background(), apikeys.APIKey{
		ID: "key_creator_bound", Name: "personal admin key", Prefix: generated.Prefix, SecretHash: generated.Hash,
		Role: auth.RoleAdmin, Scopes: []string{"*"}, CreatedBy: creator.ID, CreatedAt: time.Now().UTC(),
	}); err != nil {
		t.Fatalf("seed key: %v", err)
	}
	call := func() (int, string) {
		var role string
		handler := s.withAuth(func(w http.ResponseWriter, r *http.Request) {
			role = apiv2.UserRoleFromContext(r.Context())
			w.WriteHeader(http.StatusNoContent)
		})
		req := httptest.NewRequest(http.MethodGet, "/test", nil)
		req.TLS = &tls.ConnectionState{}
		req.Header.Set("Authorization", "Bearer "+generated.Raw)
		rec := httptest.NewRecorder()
		handler(rec, req)
		return rec.Code, role
	}
	if code, role := call(); code != http.StatusNoContent || role != auth.RoleAdmin {
		t.Fatalf("active creator: status=%d role=%q, want 204 admin", code, role)
	}
	if err := s.authStore.UpdateUserRole(creator.ID, auth.RoleViewer); err != nil {
		t.Fatalf("demote creator: %v", err)
	}
	if code, role := call(); code != http.StatusNoContent || role != auth.RoleViewer {
		t.Fatalf("demoted creator: status=%d role=%q, want 204 viewer", code, role)
	}
	if err := s.authStore.DeleteUser(creator.ID); err != nil {
		t.Fatalf("delete creator: %v", err)
	}
	if code, _ := call(); code != http.StatusUnauthorized {
		t.Fatalf("deleted creator: status=%d, want 401", code)
	}
}
