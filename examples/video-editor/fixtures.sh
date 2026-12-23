#!/bin/sh
set -eu
mkdir -p fixtures
espeak-ng -w fixtures/speech.wav 'Welcome to Rippflow Studio. Today we will build a workflow. Today we will build a workflow.'
if [ ! -f 'fixtures/intro test.mkv' ]; then
 ffmpeg -loglevel error -n -f lavfi -i color=c=black:s=640x360:r=10:d=12 -i fixtures/speech.wav -f lavfi -i anullsrc=r=16000 -map 0:v -map 1:a -map 2:a -af apad -t 12 -c:v libx264 -c:a pcm_s16le 'fixtures/intro test.mkv'
fi
printf invalid > fixtures/corrupt.mkv
