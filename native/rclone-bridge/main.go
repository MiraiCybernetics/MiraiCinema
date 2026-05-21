package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"encoding/json"
	"runtime"
	"unsafe"

	"github.com/rclone/rclone/fs"
)

const bridgeVersion = "0.1.0"

type bridgeStatus struct {
	BridgeVersion string `json:"bridge_version"`
	RcloneVersion string `json:"rclone_version"`
	GoVersion     string `json:"go_version"`
	GoOS          string `json:"go_os"`
	GoArch        string `json:"go_arch"`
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

//export MiraiRcloneBridgeFreeString
func MiraiRcloneBridgeFreeString(value *C.char) {
	C.free(unsafe.Pointer(value))
}

func main() {}
