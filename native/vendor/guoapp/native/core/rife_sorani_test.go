package core

import (
 "context"
 "encoding/base64"
 "encoding/json"
 "fmt"
 "strings"
 "testing"
 "time"
)

type soraniFixtureHost struct { moduleTestHost; refreshes int; stale bool }
func jwt(exp int64) string { return "eyJhbGciOiJub25lIn0."+base64.RawURLEncoding.EncodeToString([]byte(fmt.Sprintf(`{"exp":%d}`,exp)))+".fixture" }
func (h *soraniFixtureHost) Fetch(_ context.Context, r HTTPRequest) (HTTPResponse,error) {
 h.requests=append(h.requests,r)
 var data any
 switch {
 case strings.Contains(r.URL,"/behavior-captcha/verify"):
  var body map[string]any;json.Unmarshal(r.Body,&body);if body["id"]!="fixture" {return HTTPResponse{},fmt.Errorf("wrong captcha")};data=map[string]any{"token":"verified"}
 case strings.Contains(r.URL,"/auth/login"):
  var body map[string]any;json.Unmarshal(r.Body,&body);if body["identifier"]!="fixture-user" || body["password"]!="fixture-password" || body["captchaToken"]!="verified" {return HTTPResponse{},fmt.Errorf("login body mismatch")}
  exp:=time.Now().Add(time.Hour).Unix();if h.stale {exp=time.Now().Add(-time.Minute).Unix()}
  data=map[string]any{"token":jwt(exp),"refreshToken":jwt(time.Now().Add(24*time.Hour).Unix()),"user":map[string]any{"displayName":"fixture-user"}}
 case strings.Contains(r.URL,"/auth/refresh"):
  h.refreshes++;data=map[string]any{"token":jwt(time.Now().Add(time.Hour).Unix()),"refreshToken":jwt(time.Now().Add(24*time.Hour).Unix())}
 case strings.Contains(r.URL,"/play"):
  if !strings.HasPrefix(r.Header["Authorization"],"Bearer ") {return HTTPResponse{},fmt.Errorf("missing bearer")};data=map[string]any{"canPlay":true,"playUrl":"https://media.example.com/fixture.mp4"}
 case strings.Contains(r.URL,"/auth/logout"):data=map[string]any{}
 default:return HTTPResponse{},fmt.Errorf("unexpected fixture route %s",r.URL)
 }
 body,_:=json.Marshal(map[string]any{"code":200,"data":data});return HTTPResponse{Status:200,Body:body,URL:r.URL},nil
}
func TestRifeSoraniLoginPersistRefreshLogout(t *testing.T) {
 m,err:=readModule("bundled/sorani");if err!=nil {t.Fatal(err)}
 h:=&soraniFixtureHost{moduleTestHost:moduleTestHost{state:map[string][]byte{}},stale:true}
 p:=m.provider(h);account,ok:=providerAs[AccountProvider](p);if !ok {t.Fatal("account unavailable")}
 input:=[]byte(`{"identifier":"fixture-user","password":"fixture-password","captchaId":"fixture","track":{"bgImageWidth":320,"bgImageHeight":160,"templateImageWidth":50,"templateImageHeight":160,"startTime":1000,"stopTime":2000,"trackList":[{"x":0,"y":0,"type":"down","t":0},{"x":110,"y":0,"type":"up","t":1000}]}}`)
 if _,err=account.Account(context.Background(),"login",input);err!=nil {t.Fatal(err)}
 for _,state:=range h.state {if strings.Contains(string(state),"fixture-password") {t.Fatal("password persisted")}}
 // A new provider instance must load the persisted session, refresh and authorize playback.
 p=m.provider(h);account,_=providerAs[AccountProvider](p)
 status,err:=account.Account(context.Background(),"",nil);if err!=nil || status.(map[string]any)["loggedIn"]!=true {t.Fatalf("persisted account: %v %v",status,err)}
 media,err:=p.ResolveMedia(context.Background(),Task{DramaID:"sorani:1",Chapter:Chapter{ID:"sorani:1:2"}});if err!=nil || media.URL!="https://media.example.com/fixture.mp4" || h.refreshes!=1 {t.Fatalf("refresh/playback: %+v %v refreshes=%d",media,err,h.refreshes)}
 if _,err=account.Account(context.Background(),"logout",nil);err!=nil {t.Fatal(err)}
 status,err=account.Account(context.Background(),"",nil);if err!=nil || status.(map[string]any)["loggedIn"]!=false {t.Fatalf("logout: %v %v",status,err)}
 t.Log("SORANI_ACCOUNT_FIXTURE login=passed persisted=passed refresh=passed authorized_play=passed logout=passed password_not_stored=passed")
}
