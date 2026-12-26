package app.pilsner.projection;

import java.nio.charset.StandardCharsets;

public final class NativeProjection {
  private native int nativeVersion();
  private native int nativeCreate();
  private native void nativeDestroy(int handle);
  private native byte[] nativeProject(int handle, int operation, byte[] input);
  private native byte[] nativeLink(byte[] directory, byte[] input);

  public static void main(String[] args) {
    System.loadLibrary("pilsner_mobile_jni");
    NativeProjection engine = new NativeProjection();
    byte[] path = (args[0] + "/private-links").getBytes(StandardCharsets.UTF_8);
    byte[] list = "{\"op\":\"list\"}".getBytes(StandardCharsets.UTF_8);
    byte[] reply = engine.nativeLink(path, list);
    if (reply == null || !new String(reply, StandardCharsets.UTF_8).equals("{\"ok\":true,\"result\":[]}")) {
      throw new AssertionError("Empty mobile registry unavailable");
    }
    if (engine.nativeLink(null, list) != null || engine.nativeLink(path, new byte[96 * 1024 + 1]) != null) {
      throw new AssertionError("Native link bounds not enforced");
    }
    System.out.println("PASS: JNI reads local device registration summaries and bounds requests");
    int handle = engine.nativeCreate();
    if (engine.nativeVersion() != 1 || handle == 0) throw new AssertionError("ABI unavailable");
    try {
      String timeline = "[{\"seqStart\":1,\"seqEnd\":1,\"item\":{\"type\":"
        + "\"assistant_message\",\"text\":\"caf\u00e9 \ud83c\udf31\"}}]";
      byte[] result = engine.nativeProject(handle, 1, timeline.getBytes(StandardCharsets.UTF_8));
      if (result == null || !new String(result, StandardCharsets.UTF_8).contains("caf\u00e9 \ud83c\udf31")) {
        throw new AssertionError("JNI lost UTF-8 projection");
      }
      if (engine.nativeProject(handle, 1, null) != null
          || engine.nativeProject(handle, 1, new byte[] {(byte)0xff}) != null
          || engine.nativeProject(handle, 1, new byte[16 * 1024 * 1024 + 1]) != null) {
        throw new AssertionError("JNI accepted malformed or oversized input");
      }
    } finally {
      engine.nativeDestroy(handle);
    }
    if (engine.nativeProject(handle, 1, "[]".getBytes(StandardCharsets.UTF_8)) != null) {
      throw new AssertionError("JNI accepted a stale handle");
    }
    System.out.println("PASS: JNI links the Rust ABI and projects UTF-8 bytes");
  }
}
