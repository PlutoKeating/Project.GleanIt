/* gleanit-redact 的 C 接口。请求与回答的写法见 spec/redaction.md 第 6 节。 */
#ifndef GLEANIT_REDACT_H
#define GLEANIT_REDACT_H

#ifdef __cplusplus
extern "C" {
#endif

/* 处理一次请求：进出都是以 NUL 结尾的 UTF-8 JSON。返回值用完交给 gleanit_redact_free。
   可以在任意线程调用。 */
char *gleanit_redact_call(const char *request);

/* 放掉 gleanit_redact_call 的返回值。 */
void gleanit_redact_free(char *answer);

#ifdef __cplusplus
}
#endif

#endif
