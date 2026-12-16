using './main.bicep'

param location = readEnvironmentVariable('AZURE_LOCATION')

// The Azure recipes pass the public key at deployment time.
param adminPublicKey = readEnvironmentVariable('AZURE_SSH_PUBLIC_KEY')

// For other small VM sizes, see vmSizes in main.bicep.
param vmSizes = [
  'Standard_F1als_v7'
  'Standard_F1als_v7'
]
