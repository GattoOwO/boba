import assert from 'node:assert/strict'
import { test } from 'node:test'
import { resolutionAspect, resolutionForAspect } from '../src/controls.ts'

test('3840x1200 is 32:10, apart from 32:9 and 21:9', () => {
  assert.equal(resolutionAspect('3840x1200'), '32:10')
  assert.equal(resolutionAspect('3840x1080'), '32:9')
  assert.equal(resolutionAspect('5120x1440'), '32:9')
  assert.equal(resolutionAspect('3840x1600'), '21:9')
})

test('choosing 32:10 picks 3840x1200', () => {
  const sizes = ['5120x1440', '3840x1600', '3840x1200', '3840x1080', '2560x1440']
  const display = { displayWidth: 3840, displayHeight: 1200 }
  assert.equal(resolutionForAspect('32:10', '2560x1440', sizes, display), '3840x1200')
  assert.equal(resolutionForAspect('32:10', '3840x1200', sizes, display), '3840x1200')
})
