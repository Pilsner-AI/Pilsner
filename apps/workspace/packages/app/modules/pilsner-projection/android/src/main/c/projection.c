#include <jni.h>
#include <stdlib.h>

#include "pilsner_mobile.h"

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
