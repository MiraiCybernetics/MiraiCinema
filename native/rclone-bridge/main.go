package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"
	"unsafe"

	_ "github.com/rclone/rclone/backend/drive"
	_ "github.com/rclone/rclone/backend/local"
	"github.com/rclone/rclone/fs"
	"github.com/rclone/rclone/fs/config"
	"github.com/rclone/rclone/fs/config/configfile"
	"github.com/rclone/rclone/fs/walk"
)

const bridgeVersion = "0.1.0"

type bridgeStatus struct {
	BridgeVersion string `json:"bridge_version"`
	RcloneVersion string `json:"rclone_version"`
	GoVersion     string `json:"go_version"`
	GoOS          string `json:"go_os"`
	GoArch        string `json:"go_arch"`
}

type bridgeError struct {
	Error string `json:"error"`
}

type listResponse struct {
	RemotePath string     `json:"remote_path"`
	Count      int        `json:"count"`
	Truncated  bool       `json:"truncated"`
	Items      []listItem `json:"items"`
}

type listItem struct {
	Remote  string `json:"remote"`
	Size    int64  `json:"size"`
	ModTime string `json:"mod_time"`
}

var errLimitReached = errors.New("list limit reached")

func init() {
	configfile.Install()
}

//export MiraiRcloneBridgeStatus
func MiraiRcloneBridgeStatus() *C.char {
	payload, err := json.Marshal(bridgeStatus{
		BridgeVersion: bridgeVersion,
		RcloneVersion: fs.Version,
		GoVersion:     runtime.Version(),
		GoOS:          runtime.GOOS,
		GoArch:        runtime.GOARCH,
	})
	if err != nil {
		return C.CString(`{"error":"failed to marshal bridge status"}`)
	}
	return C.CString(string(payload))
}

//export MiraiRcloneListJson
func MiraiRcloneListJson(configPath *C.char, remotePath *C.char, limit C.int) *C.char {
	configValue := cString(configPath)
	remoteValue := strings.TrimSpace(cString(remotePath))
	if remoteValue == "" {
		return jsonString(bridgeError{Error: "remote path is required"})
	}
	if err := setConfigPath(configValue); err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}

	ctx := context.Background()
	fsys, err := fs.NewFs(ctx, remoteValue)
	if err != nil {
		return jsonString(bridgeError{Error: err.Error()})
	}

	maxItems := int(limit)
	if maxItems <= 0 || maxItems > 10000 {
		maxItems = 10000
	}

	result := listResponse{
		RemotePath: remoteValue,
		Items:      make([]listItem, 0, min(maxItems, 256)),
	}
	err = walk.ListR(ctx, fsys, "", true, -1, walk.ListObjects, func(entries fs.DirEntries) error {
		entries.ForObject(func(object fs.Object) {
			if len(result.Items) >= maxItems {
				result.Truncated = true
				return
			}
			result.Items = append(result.Items, listItem{
				Remote:  object.Remote(),
				Size:    object.Size(),
				ModTime: object.ModTime(ctx).UTC().Format(time.RFC3339Nano),
			})
		})
		if len(result.Items) >= maxItems {
			result.Truncated = true
			return errLimitReached
		}
		return nil
	})
	if err != nil && !errors.Is(err, errLimitReached) {
		return jsonString(bridgeError{Error: err.Error()})
	}
	result.Count = len(result.Items)
	return jsonString(result)
}

//export MiraiRcloneBridgeFreeString
func MiraiRcloneBridgeFreeString(value *C.char) {
	C.free(unsafe.Pointer(value))
}

func setConfigPath(value string) error {
	value = strings.TrimSpace(value)
	if value == "" {
		return nil
	}
	info, err := os.Stat(value)
	if err == nil && info.IsDir() {
		value = filepath.Join(value, "rclone.conf")
	}
	if err := config.SetConfigPath(value); err != nil {
		return err
	}
	configfile.Install()
	return nil
}

func cString(value *C.char) string {
	if value == nil {
		return ""
	}
	return C.GoString(value)
}

func jsonString(value any) *C.char {
	payload, err := json.Marshal(value)
	if err != nil {
		return C.CString(`{"error":"failed to marshal bridge response"}`)
	}
	return C.CString(string(payload))
}

func main() {}
