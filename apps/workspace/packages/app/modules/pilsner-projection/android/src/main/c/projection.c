#include <jni.h>
#include <stdlib.h>

#include "pilsner_mobile.h"

JNIEXPORT jbyteArray JNICALL
Java_app_pilsner_projection_NativeProjection_nativeLink(
    JNIEnv *env, jobject self, jbyteArray directory, jbyteArray input) {
  (void)self;
  if (directory == NULL || input == NULL) return NULL;
  jsize path_len = (*env)->GetArrayLength(env, directory);
  jsize length = (*env)->GetArrayLength(env, input);
  if (path_len <= 0 || path_len > 4096 || length <= 0 ||
      length > PILSNER_LINK_MAX_INPUT) return NULL;

  // Don't pin any Java array while waiting for a remote host.
  uint8_t path[4096];
  (*env)->GetByteArrayRegion(env, directory, 0, path_len, (jbyte *)path);
  if ((*env)->ExceptionCheck(env)) return NULL;
  uint8_t *bytes = malloc((size_t)length);
  if (bytes == NULL) return NULL;
  (*env)->GetByteArrayRegion(env, input, 0, length, (jbyte *)bytes);
  if ((*env)->ExceptionCheck(env)) {
    free(bytes);
    return NULL;
  }
  uint8_t *output = malloc(PILSNER_LINK_MAX_OUTPUT);
  if (output == NULL) {
    free(bytes);
    return NULL;
  }
  size_t size = pilsner_mobile_link(path, (size_t)path_len, bytes, (size_t)length,
                                    output, PILSNER_LINK_MAX_OUTPUT);
  free(bytes);
  jbyteArray result = NULL;
  if (size > 0 && size <= PILSNER_LINK_MAX_OUTPUT) {
    result = (*env)->NewByteArray(env, (jsize)size);
    if (result != NULL) {
      (*env)->SetByteArrayRegion(env, result, 0, (jsize)size, (const jbyte *)output);
    }
  }
  free(output);
  return result;
}

JNIEXPORT jint JNICALL
Java_app_pilsner_projection_NativeProjection_nativeVersion(JNIEnv *env, jobject self) {
  (void)env;
  (void)self;
  return (jint)pilsner_mobile_abi_version();
}

JNIEXPORT jint JNICALL
Java_app_pilsner_projection_NativeProjection_nativeCreate(JNIEnv *env, jobject self) {
  (void)env;
  (void)self;
  return (jint)pilsner_mobile_create();
}

JNIEXPORT void JNICALL
Java_app_pilsner_projection_NativeProjection_nativeDestroy(JNIEnv *env, jobject self, jint handle) {
  (void)env;
  (void)self;
  pilsner_mobile_destroy((uint32_t)handle);
}

JNIEXPORT jbyteArray JNICALL
Java_app_pilsner_projection_NativeProjection_nativeProject(
    JNIEnv *env, jobject self, jint handle, jint operation, jbyteArray input) {
  (void)self;
  if (input == NULL) return NULL;
  jsize length = (*env)->GetArrayLength(env, input);
  if (length <= 0 || length > PILSNER_MOBILE_MAX_BYTES) return NULL;
  uint8_t *bytes = malloc((size_t)length);
  if (bytes == NULL) return NULL;
  (*env)->GetByteArrayRegion(env, input, 0, length, (jbyte *)bytes);
  if ((*env)->ExceptionCheck(env)) {
    free(bytes);
    return NULL;
  }
  size_t size = pilsner_mobile_process((uint32_t)handle, (uint32_t)operation,
                                       bytes, (size_t)length);
  free(bytes);
  if (size == 0 || size > PILSNER_MOBILE_MAX_BYTES) return NULL;
  jbyteArray out = (*env)->NewByteArray(env, (jsize)size);
  if (out == NULL) return NULL;
  jbyte *dest = (*env)->GetByteArrayElements(env, out, NULL);
  if (dest == NULL) return NULL;
  size_t copied = pilsner_mobile_take_result((uint32_t)handle, (uint8_t *)dest, size);
  (*env)->ReleaseByteArrayElements(env, out, dest, copied == size ? 0 : JNI_ABORT);
  return copied == size ? out : NULL;
}
