# Protocol references

Feishu's `feishu/schema.rs` and `feishu/pbbp2.proto` transcribe the wire fields of
[larksuite/oapi-sdk-python v1.5.3](https://github.com/larksuite/oapi-sdk-python/tree/v1.5.3/lark_oapi/ws).
The protobuf codec is prost; no SDK runtime or generated Python code is embedded.

DingTalk's framing follows
[dingtalk-stream-sdk-python 8d8bb1c630848fee1ae8c7bdd11bc1b78097b611](https://github.com/open-dingtalk/dingtalk-stream-sdk-python/tree/8d8bb1c630848fee1ae8c7bdd11bc1b78097b611/dingtalk_stream)
(`stream.py`, `frames.py`, `handlers.py`, `chatbot.py`). No SDK runtime is embedded.

## MIT notices

Copyright (c) 2023 Lark Technologies Pte. Ltd.

Copyright (c) 2023 钉钉开放平台团队

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
